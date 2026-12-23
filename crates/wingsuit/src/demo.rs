//! Demo: the real agent loop, policy, guard, audit and overlay renderer
//! running against a small fake mail app. 'wingsuit demo' uses a scripted
//! model so it works offline; 'wingsuit demo --live' drives it with the
//! model from the config file, so the whole pipeline runs for real without
//! touching the desktop.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use wingsuit_core::action::{Action, MouseButton};
use wingsuit_core::agent::{Agent, AgentSettings, LoopMode, TaskReport};
use wingsuit_core::audit::{Audit, ScreenshotPolicy, verify};
use wingsuit_core::frame::{Frame, Point, Rect, ViewGeom, WindowInfo};
use wingsuit_core::platform::{Caps, Platform, PlatformError};
use wingsuit_core::policy::{Policy, Scope, Speed};
use wingsuit_core::provenance::Request;
use wingsuit_core::provider::{ChatProvider, ScriptedProvider};
use wingsuit_core::ui::{ConfirmCard, ConfirmOption, OverlayPrefs, OverlayView};
use wingsuit_overlay::Renderer;

const W: u32 = 1280;
const H: u32 = 800;
/// The fake mail window on screen.
const WIN: Rect = Rect::new(240, 90, 800, 620);
const TO_FIELD: Rect = Rect::new(280, 180, 720, 44);
const BODY: Rect = Rect::new(280, 260, 720, 250);
const SEND: Rect = Rect::new(800, 630, 180, 44);
const CANCEL: Rect = Rect::new(680, 630, 100, 44);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    None,
    To,
    Body,
}

/// State of the fake mail app. It reacts to injected input and re-renders,
/// so a real model sees the consequences of what it does.
struct Mail {
    to: String,
    body: String,
    focus: Focus,
    sent: bool,
}

impl Mail {
    fn new() -> Self {
        Self {
            to: "sam@example.com".into(),
            body: String::new(),
            focus: Focus::None,
            sent: false,
        }
    }

    fn click(&mut self, p: Point) {
        self.focus = if TO_FIELD.contains(p) {
            Focus::To
        } else if BODY.contains(p) {
            Focus::Body
        } else if SEND.contains(p) {
            self.sent = true;
            Focus::None
        } else {
            Focus::None
        };
    }

    fn type_text(&mut self, text: &str) {
        match self.focus {
            Focus::To => self.to.push_str(text),
            Focus::Body => self.body.push_str(text),
            Focus::None => {}
        }
    }

    fn render(&self, renderer: &mut Renderer, seq: u64) -> Frame {
        let mut px = tiny_skia::Pixmap::new(W, H).expect("pixmap");
        let fill = |px: &mut tiny_skia::Pixmap, r: Rect, rgb: [u8; 3]| {
            let Some(rect) = tiny_skia::IntRect::from_ltrb(r.x, r.y, r.right(), r.bottom()) else {
                return;
            };
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..tiny_skia::Paint::default()
            };
            paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
            px.fill_rect(
                rect.to_rect(),
                &paint,
                tiny_skia::Transform::identity(),
                None,
            );
        };
        fill(
            &mut px,
            Rect::new(0, 0, W as i32, H as i32),
            [226, 229, 236],
        );
        // A second window behind the mail window, to show masking of what the model sees.
        fill(&mut px, Rect::new(900, 120, 340, 500), [120, 130, 150]);
        fill(&mut px, WIN, [252, 252, 252]);
        fill(&mut px, Rect::new(WIN.x, WIN.y, WIN.w, 48), [237, 238, 242]);
        fill(
            &mut px,
            Rect::new(WIN.x + WIN.w - 40, WIN.y + 16, 16, 16),
            [236, 95, 103],
        );
        renderer.draw_text(
            &mut px,
            "New message",
            WIN.x as f32 + 20.0,
            WIN.y as f32 + 12.0,
            16.0,
            cosmic_text::Weight::MEDIUM,
            [40, 40, 44],
        );
        renderer.draw_text(
            &mut px,
            "To:",
            WIN.x as f32 + 20.0,
            TO_FIELD.y as f32 + 12.0,
            15.0,
            cosmic_text::Weight::NORMAL,
            [60, 60, 66],
        );
        fill(
            &mut px,
            TO_FIELD,
            if self.focus == Focus::To {
                [235, 243, 255]
            } else {
                [255, 255, 255]
            },
        );
        renderer.draw_text(
            &mut px,
            &self.to,
            TO_FIELD.x as f32 + 10.0,
            TO_FIELD.y as f32 + 11.0,
            15.0,
            cosmic_text::Weight::NORMAL,
            [20, 20, 24],
        );
        fill(
            &mut px,
            BODY,
            if self.focus == Focus::Body {
                [235, 243, 255]
            } else {
                [255, 255, 255]
            },
        );
        for (i, line) in wrap_chars(&self.body, 70).iter().enumerate() {
            renderer.draw_text(
                &mut px,
                line,
                BODY.x as f32 + 10.0,
                BODY.y as f32 + 10.0 + i as f32 * 22.0,
                15.0,
                cosmic_text::Weight::NORMAL,
                [20, 20, 24],
            );
        }
        if self.body.is_empty() && self.focus != Focus::Body {
            renderer.draw_text(
                &mut px,
                "Write your message here",
                BODY.x as f32 + 10.0,
                BODY.y as f32 + 10.0,
                15.0,
                cosmic_text::Weight::NORMAL,
                [170, 172, 180],
            );
        }
        fill(&mut px, CANCEL, [235, 236, 240]);
        renderer.draw_text(
            &mut px,
            "Cancel",
            CANCEL.x as f32 + 28.0,
            CANCEL.y as f32 + 12.0,
            15.0,
            cosmic_text::Weight::MEDIUM,
            [40, 40, 44],
        );
        fill(
            &mut px,
            SEND,
            if self.sent {
                [40, 150, 100]
            } else {
                [37, 99, 235]
            },
        );
        renderer.draw_text(
            &mut px,
            if self.sent { "Sent" } else { "Send" },
            SEND.x as f32 + 68.0,
            SEND.y as f32 + 12.0,
            15.0,
            cosmic_text::Weight::MEDIUM,
            [255, 255, 255],
        );
        if self.sent {
            fill(
                &mut px,
                Rect::new(WIN.x + 250, WIN.y + 120, 300, 40),
                [220, 245, 232],
            );
            renderer.draw_text(
                &mut px,
                "Message sent to sam@example.com",
                WIN.x as f32 + 262.0,
                WIN.y as f32 + 130.0,
                14.0,
                cosmic_text::Weight::MEDIUM,
                [20, 100, 60],
            );
        }
        Frame::new(W, H, px.take(), seq).expect("pixmap size matches")
    }
}

fn wrap_chars(text: &str, per_line: usize) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        let chars: Vec<char> = paragraph.chars().collect();
        for chunk in chars.chunks(per_line.max(1)) {
            out.push(chunk.iter().collect());
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// The fake desktop: a reactive mail app plus the scripted-confirm behaviour of FakePlatform.
struct DemoApp {
    inner: wingsuit_core::platform::FakePlatform,
    slot: Arc<wingsuit_platform::frame_slot::FrameSlot>,
    app: Mutex<Mail>,
    seq: std::sync::atomic::AtomicU64,
}

#[async_trait]
impl Platform for DemoApp {
    fn caps(&self) -> Caps {
        Caps {
            knows_focus: true,
            knows_windows: true,
            knows_cursor: true,
            clickable_overlay: true,
        }
    }

    fn logical_size(&self) -> Option<(u32, u32)> {
        Some((W, H))
    }

    async fn latest_frame(&self) -> Result<Frame, PlatformError> {
        self.slot
            .latest()
            .ok_or(PlatformError::Unavailable("no frame"))
    }

    async fn frame_after(&self, seq: u64, timeout: Duration) -> Result<Frame, PlatformError> {
        self.slot.wait_after(seq, timeout).await
    }

    async fn focused_window(&self) -> Result<WindowInfo, PlatformError> {
        self.inner.focused_window().await
    }

    async fn occluding_windows(&self) -> Result<Vec<Rect>, PlatformError> {
        self.inner.occluding_windows().await
    }

    async fn pointer_position(&self) -> Result<Option<Point>, PlatformError> {
        self.inner.pointer_position().await
    }

    async fn perform(&self, action: &Action, geom: &ViewGeom) -> Result<(), PlatformError> {
        self.inner.perform(action, geom).await?;
        {
            let mut app = self.app.lock().unwrap_or_else(|e| e.into_inner());
            match action {
                Action::Click {
                    x,
                    y,
                    button: MouseButton::Left,
                    ..
                }
                | Action::DoubleClick { x, y, .. } => {
                    app.click(geom.to_capture(Point::new(*x, *y)))
                }
                Action::Type { text, .. } => app.type_text(text),
                _ => {}
            }
        }
        self.redraw();
        Ok(())
    }

    async fn show(&self, view: &OverlayView) -> Result<(), PlatformError> {
        self.inner.show(view).await
    }

    async fn confirm(&self, card: &ConfirmCard) -> Result<ConfirmOption, PlatformError> {
        self.inner.confirm(card).await
    }

    fn last_view(&self) -> OverlayView {
        self.inner.last_view()
    }
}

impl DemoApp {
    fn redraw(&self) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 2;
        let app = self.app.lock().unwrap_or_else(|e| e.into_inner());
        let mut renderer =
            Renderer::new(wingsuit_overlay::Theme::default(), &OverlayPrefs::default());
        self.slot.push(app.render(&mut renderer, seq));
    }
}

fn cursor(frame: &mut Frame, x: i32, y: i32) {
    for (dx, dy) in [(-8, -8), (7, 7), (-8, 7), (7, -8)] {
        frame.fill(Rect::new(x + dx - 2, y + dy - 2, 5, 5), [255, 255, 255]);
        frame.fill(Rect::new(x + dx - 1, y + dy - 1, 3, 3), [17, 17, 27]);
    }
}

fn composite(screen: &Frame, overlay: &wingsuit_overlay::RgbaImage) -> image::RgbaImage {
    let mut out = image::RgbaImage::from_raw(screen.width, screen.height, screen.data.to_vec())
        .expect("screen size");
    for (px, dst) in overlay.data.as_chunks::<4>().0.iter().zip(out.pixels_mut()) {
        let a = px[3] as u32;
        for k in 0..3 {
            dst.0[k] = ((px[k] as u32 * a + dst.0[k] as u32 * (255 - a)) / 255) as u8;
        }
    }
    out
}

/// Bottom-left inset: the exact image the model was last sent, decoded from the provider request.
fn paste_model_view(out: &mut image::RgbaImage, image: Option<&[u8]>) {
    let Some(bytes) = image else { return };
    let Ok(img) = image::load_from_memory(bytes) else {
        return;
    };
    let scale = 320.0 / img.width() as f64;
    let thumb = img.resize_exact(
        320,
        (img.height() as f64 * scale) as u32,
        image::imageops::FilterType::Triangle,
    );
    let (x, y) = (24u32, 800 - thumb.height() - 44);
    let panel =
        image::RgbaImage::from_pixel(368, thumb.height() + 40, image::Rgba([41, 44, 60, 235]));
    image::imageops::replace(out, &panel, x as i64 - 12, y as i64 - 28);
    image::imageops::replace(out, &thumb.to_rgba8(), x as i64, y as i64);
}

/// The live provider from the config file, when 'demo --live' is used.
pub struct LiveProvider {
    pub provider: Arc<dyn ChatProvider>,
    pub guard: Arc<dyn ChatProvider>,
}

/// Runs the demo and writes one PNG per frame plus the audit trail into 'out'.
pub async fn run(
    speed: f64,
    out: &Path,
    live: Option<LiveProvider>,
    task: Option<String>,
) -> anyhow::Result<TaskReport> {
    let frames_dir = out.join("frames");
    let _ = std::fs::remove_dir_all(&frames_dir);
    std::fs::create_dir_all(&frames_dir)?;
    let audit_dir = out.join("audit");
    let _ = std::fs::remove_dir_all(&audit_dir);

    let prefs = OverlayPrefs::default();
    let (palette, source) = wingsuit_platform::theme::choose(&prefs);
    println!(
        "Demo on the {source} palette ({}). Frames go to {}",
        if palette.dark { "dark" } else { "light" },
        frames_dir.display()
    );
    let theme = wingsuit_overlay::Theme::blend(&palette, &prefs);

    let slot = wingsuit_platform::FrameSlot::new();
    let inner = wingsuit_core::platform::FakePlatform::new(W, H).set_logical_size(W, H);
    inner
        .set_window(WindowInfo {
            app_id: Some("org.example.mail".into()),
            class: Some("mail".into()),
            title: Some("New message".into()),
            pid: Some(4242),
            geometry: Some(WIN),
        })
        .set_other_windows(vec![(WindowInfo::unknown(), Rect::new(900, 120, 340, 500))]);
    let confirm_delay = Duration::from_millis((2200.0 / speed).max(200.0) as u64);
    let inner = inner
        .answer(ConfirmOption::Approve)
        .confirm_delay(confirm_delay);
    let app = DemoApp {
        inner,
        slot: Arc::clone(&slot),
        app: Mutex::new(Mail::new()),
        seq: std::sync::atomic::AtomicU64::new(0),
    };
    app.redraw();

    let latency = Duration::from_millis((900.0 / speed).max(50.0) as u64);
    let step =
        |thought: &str, actions: &str| format!(r#"{{"thought":"{thought}","actions":{actions}}}"#);
    let scripted_replies = [
        step(
            "Filling in the body",
            r#"[{"do":"say","text":"Clicking the message body"},{"do":"annotate","shape":"box","x":28,"y":158,"w":744,"h":274,"label":"The message body"},{"do":"click","x":120,"y":200},{"do":"type","text":"Hi Sam, the numbers you asked for are attached."}]"#,
        ),
        step(
            "Ready to send",
            r#"[{"do":"say","text":"Ready to send"},{"do":"annotate","shape":"circle","x":548,"y":530,"w":204,"h":64,"label":"Send"},{"do":"click","x":650,"y":562,"risk":"send"}]"#,
        ),
        step(
            "Done",
            r#"[{"do":"done","summary":"Email to sam@example.com written and sent"}]"#,
        ),
    ];
    let scripted = Arc::new(ScriptedProvider::new(scripted_replies).with_latency(latency));
    let provider: Arc<dyn ChatProvider> = match &live {
        Some(l) => Arc::clone(&l.provider),
        None => scripted.clone(),
    };
    let last_image: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let provider: Arc<dyn ChatProvider> = Arc::new(RecordingProvider {
        inner: provider,
        last_image: Arc::clone(&last_image),
    });

    let audit = Audit::open(&audit_dir, ScreenshotPolicy::Always, Vec::new()).expect("audit dir");
    let audit_path = audit.path().expect("enabled");
    let (_tx, rx) = mpsc::channel(16);
    let mut policy = Policy::default();
    policy.speed = Speed::Fast;
    let settings = AgentSettings {
        scope: Scope::ActiveWindow,
        mask_other_windows: true,
        history_images: 3,
        r#loop: LoopMode::Stream,
        ..AgentSettings::default()
    };
    let platform_arc: Arc<dyn Platform> = Arc::new(app);
    let mut agent =
        Agent::new(Arc::clone(&platform_arc), provider, policy, audit, rx).with_settings(settings);
    if let Some(l) = &live {
        agent = agent.with_model_guard(Arc::new(wingsuit_core::guard::ModelGuard::new(
            Arc::clone(&l.guard),
        )));
    }
    let task = task.unwrap_or_else(|| "Write \"Hi Sam, the numbers you asked for are attached.\" in the message body and send the email.".to_string());
    println!(
        "task: {task}  ({})",
        if live.is_some() {
            "live model"
        } else {
            "scripted model"
        }
    );
    let handle = tokio::spawn(agent.run(Request::operator(task)));

    let mut renderer = Renderer::new(theme, &prefs);
    let mut index = 0u32;
    let mut last_key = String::new();
    let start = std::time::Instant::now();
    while !handle.is_finished() {
        let view = platform_arc.last_view();
        let pointer = platform_arc.pointer_position().await.ok().flatten();
        let frame = slot.latest();
        let key = format!(
            "{:?}|{}|{:?}|{:?}|{:?}",
            view.state,
            view.headline,
            view.confirm.as_ref().map(|c| c.title.clone()),
            pointer.map(|p| (p.x / 16, p.y / 16)),
            frame.as_ref().map(|f| f.seq)
        );
        if key != last_key {
            last_key = key;
            renderer.settle();
            let overlay = renderer.render(&view, W, H, None);
            let mut frame = frame.unwrap_or_else(|| Frame::blank(W, H, [0, 0, 0], 0));
            if let Some(p) = pointer {
                cursor(&mut frame, p.x, p.y);
            }
            let mut image = composite(&frame, &overlay);
            let last = last_image.lock().unwrap_or_else(|e| e.into_inner()).clone();
            paste_model_view(&mut image, last.as_deref());
            image.save(frames_dir.join(format!("frame-{index:04}.png")))?;
            index += 1;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let report = handle.await?;
    let _ = start;
    println!(
        "model calls: {}, actions per call: {:.2} (steps {}, actions run {})",
        report.model_calls,
        report.actions_executed as f64 / report.model_calls.max(1) as f64,
        report.steps,
        report.actions_executed
    );
    if report.flushes + report.relocations > 0 {
        println!(
            "stream: {} plans cut short, {} actions relocated",
            report.flushes, report.relocations
        );
    }
    let view = platform_arc.last_view();
    renderer.settle();
    let overlay = renderer.render(&view, W, H, None);
    let frame = slot
        .latest()
        .unwrap_or_else(|| Frame::blank(W, H, [0, 0, 0], 0));
    let mut image = composite(&frame, &overlay);
    let last = last_image.lock().unwrap_or_else(|e| e.into_inner()).clone();
    paste_model_view(&mut image, last.as_deref());
    image.save(frames_dir.join(format!("frame-{index:04}.png")))?;
    index += 1;

    let chain = verify(&audit_path)?;
    println!("{} frames written", index);
    println!(
        "audit trail: {} ({} records, {})",
        audit_path.display(),
        chain.records,
        if chain.is_intact() {
            "chain intact"
        } else {
            "CHAIN BROKEN"
        }
    );
    if let Some(ffmpeg) = which_ffmpeg() {
        let mp4 = out.join("demo.mp4");
        let status = std::process::Command::new(ffmpeg)
            .args(["-y", "-loglevel", "error", "-framerate", "10", "-i"])
            .arg(frames_dir.join("frame-%04d.png"))
            .args(["-vf", "fps=10,format=yuv420p", "-movflags", "+faststart"])
            .arg(&mp4)
            .status();
        if let Ok(s) = status
            && s.success()
        {
            println!("video: {}", mp4.display());
        }
    }
    Ok(report)
}

/// Remembers the last screenshot that was sent to the model, for the demo inset.
struct RecordingProvider {
    inner: Arc<dyn ChatProvider>,
    last_image: Arc<Mutex<Option<Vec<u8>>>>,
}

#[async_trait]
impl ChatProvider for RecordingProvider {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn kind(&self) -> &'static str {
        self.inner.kind()
    }
    fn endpoint(&self) -> Option<&str> {
        self.inner.endpoint()
    }
    fn pricing(&self) -> Option<wingsuit_core::provider::Pricing> {
        self.inner.pricing()
    }
    async fn chat(
        &self,
        req: &wingsuit_core::provider::ChatRequest,
    ) -> Result<wingsuit_core::provider::ChatResponse, wingsuit_core::provider::ProviderError> {
        for part in req
            .messages
            .iter()
            .rev()
            .flat_map(|m| m.content.iter().rev())
        {
            if let wingsuit_core::provider::ContentPart::Image { data, .. } = part {
                *self.last_image.lock().unwrap_or_else(|e| e.into_inner()) = Some(data.to_vec());
                break;
            }
        }
        let result = self.inner.chat(req).await;
        match &result {
            Ok(r) => println!(
                "  model: {:.1}s, {} tokens in / {} out: {}",
                r.latency.as_secs_f64(),
                r.usage.input_tokens,
                r.usage.output_tokens,
                r.text
                    .replace('\n', " ")
                    .chars()
                    .take(160)
                    .collect::<String>()
            ),
            Err(e) => println!("  model error: {e}"),
        }
        result
    }
}

fn which_ffmpeg() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("ffmpeg"))
            .find(|c| c.is_file())
    })
}
