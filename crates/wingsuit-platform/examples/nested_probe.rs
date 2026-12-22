//! End-to-end probe against a nested, private KWin session (see
//! dev/nested-kwin.sh). Exercises the portal, capture, input, KWin bridge and
//! overlay on a real compositor without touching the user's session.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::action::{Action, Risk, Shape};
use wingsuit_core::frame::ViewGeom;
use wingsuit_core::platform::Platform;
use wingsuit_core::ui::{Annotation, ConfirmCard, Meter, OverlayView, State};
use wingsuit_platform::{LinuxOptions, PlatformEvent, connect};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env().add_directive("info".parse()?),
        )
        .with_target(false)
        .without_time()
        .init();
    let cache = PathBuf::from(
        std::env::var("XDG_CACHE_HOME").unwrap_or_else(|_| "/tmp/opencode/nested/cache".into()),
    );
    let out = PathBuf::from("/tmp/opencode/nested/out");
    std::fs::create_dir_all(&out)?;
    if std::env::args().any(|a| a == "--no-portal") {
        return kwin_and_overlay_only(out).await;
    }
    let env = wingsuit_platform::inspect().await;
    println!("env: {env:?}");

    let t0 = std::time::Instant::now();
    let platform = connect(LinuxOptions {
        source: wingsuit_core::config::CaptureSource::Monitor,
        restore_token: None,
        token_file: Some(cache.join("restore_token")),
        cache_dir: cache.clone(),
        overlay: true,
        overlay_prefs: Default::default(),
        key_base: 0,
    })
    .await?;
    println!("connected in {:?} (portal consent included)", t0.elapsed());
    for (k, v) in platform.telemetry() {
        println!("  {k}: {v}");
    }
    let frame = platform.latest_frame().await?;
    println!("frame {}x{} seq {}", frame.width, frame.height, frame.seq);
    std::fs::write(
        out.join("1-capture.png"),
        frame
            .encode(wingsuit_core::frame::ImageFormat::Png, 0)
            .map_err(anyhow::Error::msg)?,
    )?;

    // Overlay: acting state with an annotation.
    let mut view = OverlayView {
        state: State::Acting,
        headline: "Nested probe: drawing the overlay".into(),
        detail: Some("move the pointer inside the test window".into()),
        bubble: None,
        annotations: vec![Annotation {
            shape: Shape::Box,
            rect: wingsuit_core::frame::Rect::new(40, 40, 500, 300),
            label: Some("xmessage window".into()),
        }],
        confirm: None,
        meter: Meter {
            step: 1,
            max_steps: 40,
            elapsed_seconds: 2,
            tokens: 1200,
            cost: None,
        },
        target: platform.focused_window().await.ok().map(|w| w.label()),
    };
    platform.show(&view).await?;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let f = platform
        .frame_after(frame.seq, Duration::from_secs(2))
        .await?;
    std::fs::write(
        out.join("2-overlay.png"),
        f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
            .map_err(anyhow::Error::msg)?,
    )?;

    // Input: move in a small square, then click inside the test window area (harmless there).
    let before = platform.pointer_position().await?;
    for i in 0..20 {
        let (x, y) = match i % 4 {
            0 => (200, 150),
            1 => (280, 150),
            2 => (280, 210),
            _ => (200, 210),
        };
        platform
            .perform(&Action::Move { x, y }, &ViewGeom::IDENTITY)
            .await?;
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let after = platform.pointer_position().await?;
    println!("pointer before {before:?} after {after:?}");
    platform
        .perform(
            &Action::Click {
                x: 290,
                y: 180,
                button: Default::default(),
                risk: None,
            },
            &ViewGeom::IDENTITY,
        )
        .await?;
    println!("click injected");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let f = platform.frame_after(f.seq, Duration::from_secs(2)).await?;
    std::fs::write(
        out.join("3-after-click.png"),
        f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
            .map_err(anyhow::Error::msg)?,
    )?;

    let w = platform.focused_window().await?;
    println!("focused: {}", w.label());
    println!(
        "occluding windows: {:?}",
        platform.occluding_windows().await?
    );

    // Decision card, then a real confirm() that the harness may answer by clicking Approve.
    view.state = State::Decision;
    view.headline = "About to send something".into();
    view.detail = None;
    view.confirm = Some(ConfirmCard::for_risk(
        Risk::Send,
        &Action::click(1, 2),
        "nested probe",
        "probe",
        true,
    ));
    platform.show(&view).await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let f = platform.frame_after(f.seq, Duration::from_secs(2)).await?;
    std::fs::write(
        out.join("4-decision.png"),
        f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
            .map_err(anyhow::Error::msg)?,
    )?;

    let platform_arc: Arc<wingsuit_platform::LinuxPlatform> = Arc::clone(&platform);
    let confirm = tokio::spawn(async move {
        let card = ConfirmCard::for_risk(
            Risk::Send,
            &Action::click(1, 2),
            "nested probe",
            "probe",
            true,
        );
        platform_arc.confirm(&card).await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    let answer = loop {
        for ev in platform.poll_overlay() {
            println!("overlay event: {ev:?}");
        }
        if confirm.is_finished() {
            break confirm
                .await
                .map_err(|e| wingsuit_core::platform::PlatformError::Failed(e.to_string()));
        }
        if std::time::Instant::now() > deadline {
            break Err(wingsuit_core::platform::PlatformError::Failed(
                "timeout waiting for the overlay answer".into(),
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    println!("confirm() resolved with: {answer:?}");

    platform.show(&OverlayView::idle()).await?;
    let events: Vec<PlatformEvent> = Vec::new();
    println!("events: {events:?}");
    platform.shutdown().await;
    println!("done");
    Ok(())
}

/// Tests the parts that need no portal consent: the KWin scripting bridge and the layer-shell overlay.
async fn kwin_and_overlay_only(out: PathBuf) -> anyhow::Result<()> {
    use std::time::Duration;
    use wingsuit_core::ui::{Annotation, Meter, OverlayView, State};
    use wingsuit_platform::overlay_wayland::{OverlayCmd, OverlayOptions};

    let cache = PathBuf::from(std::env::var("XDG_CACHE_HOME").unwrap());
    let bridge = wingsuit_platform::kwin::connect(&cache).await?;
    println!("KWin bridge connected (script id {})", bridge.script_id);
    bridge.refresh().await?;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    {
        let state = bridge.state();
        let s = state.lock().unwrap();
        for w in &s.windows {
            println!(
                "  window cls={} title={:?} active={} minimized={} geometry=({},{}) {}x{} pid={}",
                w.cls, w.title, w.active, w.minimized, w.x, w.y, w.w, w.h, w.pid
            );
        }
        println!("  active: {:?}", s.active().map(|w| w.cls.clone()));
    }
    // Give the D-Bus monitor in the harness time to catch the traffic, and the
    // bridge's timer time to push the cursor position a few times.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let state = bridge.state();
        let s = state.lock().unwrap();
        println!(
            "  cursor feed: {} (last position {:?}, {:?} old)",
            if s.fresh_cursor().is_some() {
                "live"
            } else {
                "silent"
            },
            s.cursor,
            s.cursor_at.map(|at| at.elapsed())
        );
    }
    let started = std::time::Instant::now();
    let cursor = bridge.cursor().await;
    println!("  cursor read in {:?}: {cursor:?}", started.elapsed());
    if started.elapsed() > Duration::from_millis(20) {
        println!("  (slow: served by a one-shot script, the feed is not running)");
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let (palette, _) = wingsuit_platform::theme::detect();
    let options = OverlayOptions {
        logical: (1280, 800),
        pixel_size: (1280, 800),
        output_pos: None,
        prefs: Default::default(),
        palette,
    };
    let handle = wingsuit_platform::overlay_wayland::spawn(options, tx)?;
    let ready = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
    println!("overlay: {ready:?}");
    let view = OverlayView {
        state: State::Acting,
        headline: "Nested probe: overlay on a real KWin".into(),
        detail: Some("drawn through zwlr_layer_shell".into()),
        bubble: None,
        annotations: vec![Annotation {
            shape: Shape::Box,
            rect: wingsuit_core::frame::Rect::new(50, 50, 480, 280),
            label: Some("xmessage".into()),
        }],
        confirm: None,
        meter: Meter {
            step: 2,
            max_steps: 40,
            elapsed_seconds: 3,
            tokens: 900,
            cost: None,
        },
        target: Some("wingsuit-probe".into()),
    };
    handle
        .send(OverlayCmd::Show(view))
        .map_err(anyhow::Error::msg)?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    // Ask KWin itself for a screenshot of the virtual output.
    let shot = std::process::Command::new("busctl")
        .args([
            "--user",
            "call",
            "org.kde.KWin",
            "/org/kde/KWin/ScreenShot2",
            "org.kde.KWin.ScreenShot2",
            "CaptureScreen",
            "ssa{sv}",
            "wingsuit-probe",
            "0",
            "1",
            "include_cursor",
            "b",
            "true",
            "native_resolution",
            "b",
            "true",
        ])
        .output();
    match shot {
        Ok(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            println!("screenshot reply: {}", stdout.trim());
            let _ = std::fs::write(out.join("screenshot-reply.txt"), stdout.as_bytes());
        }
        Ok(o) => println!(
            "screenshot refused: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => println!("screenshot: {e}"),
    }
    handle.send(OverlayCmd::Clear).map_err(anyhow::Error::msg)?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(ev) = rx.try_recv() {
        let _ = format!("{ev:?}");
    }
    bridge.unload().await?;
    println!("done (no-portal mode)");
    Ok(())
}
