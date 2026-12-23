//! The Linux platform: portal session, PipeWire capture, libei input and the
//! overlay, wired together behind the Platform trait.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use wingsuit_core::action::{Action, MouseButton, ZoomDirection};
use wingsuit_core::config::CaptureSource;
use wingsuit_core::frame::{Frame, Point, Rect, ViewGeom, WindowInfo};
use wingsuit_core::platform::{CancelFlag, Caps, Outcome, Platform, PlatformError};
use wingsuit_core::ui::{ConfirmCard, ConfirmOption, OverlayPrefs, OverlayView};

use crate::eis::EisInput;
use crate::frame_slot::FrameSlot;
use crate::keys;
use crate::kwin::{self, KWinBridge, KWinState};
use crate::overlay_wayland::{self, OverlayCmd, OverlayEvent, OverlayHandle, OverlayOptions};
use crate::pipewire;
use crate::portal::{self, PortalSession, SessionOptions};

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("{0}")]
    Portal(#[from] portal::PortalError),
    #[error("{0}")]
    Eis(#[from] crate::eis::EisError),
    #[error("{0}")]
    Capture(#[from] pipewire::CaptureError),
    #[error("overlay: {0}")]
    Overlay(String),
}

/// Options for connecting to the desktop.
#[derive(Debug, Clone)]
pub struct LinuxOptions {
    pub source: CaptureSource,
    pub restore_token: Option<String>,
    pub token_file: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub overlay: bool,
    pub overlay_prefs: OverlayPrefs,
    /// Offset added to Linux key codes before they go out on the libei channel.
    /// libei takes the codes of linux/input-event-codes.h as they are, so this
    /// is 0. It exists only for a compositor that turns out to differ.
    pub key_base: u32,
}

/// The eight intermediate points of a drag from `from` to `to`, end included.
fn drag_steps(from: (f64, f64), to: (f64, f64)) -> Vec<(f64, f64)> {
    (1..=8)
        .map(|i| {
            let t = i as f64 / 8.0;
            (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
        })
        .collect()
}

/// The desktop as far as the agent loop is concerned.
pub struct LinuxPlatform {
    slot: Arc<FrameSlot>,
    eis: Arc<EisInput>,
    kwin: Option<Arc<KWinBridge>>,
    overlay: Option<OverlayHandle>,
    logical: (u32, u32),
    stream_pos: (i32, i32),
    caps: Caps,
    events: Mutex<mpsc::Receiver<OverlayEvent>>,
    last_view: Mutex<OverlayView>,
    /// The decision being waited on, so a chat window can answer it too.
    pending_confirm: Arc<Mutex<Option<overlay_wayland::ConfirmReply>>>,
    hover: Duration,
    session: PortalSession,
}

/// What 'wingsuit doctor' reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub session_type: String,
    pub desktop: String,
    pub wayland: bool,
    pub portal_remote_desktop_version: Option<u32>,
    pub portal_screencast_version: Option<u32>,
    pub portal_eis: bool,
    pub kwin_scripting: bool,
    pub palette_source: &'static str,
}

/// Looks at the session without touching the screen or asking for consent.
pub async fn inspect() -> Environment {
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let rd = ashpd::desktop::remote_desktop::RemoteDesktop::new()
        .await
        .ok();
    let sc = ashpd::desktop::screencast::Screencast::new().await.ok();
    let rd_version = rd.as_ref().map(|p| p.version());
    let sc_version = sc.as_ref().map(|p| p.version());
    let kwin_scripting = match zbus::Connection::session().await {
        Ok(conn) => conn
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "isScriptLoaded",
                &("wingsuit-probe",),
            )
            .await
            .ok()
            .and_then(|m| m.body().deserialize::<bool>().ok())
            .map(|_| true)
            .unwrap_or(false),
        Err(_) => false,
    };
    let (_, palette_source) = crate::theme::detect();
    Environment {
        session_type,
        desktop,
        wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        portal_remote_desktop_version: rd_version,
        portal_screencast_version: sc_version,
        portal_eis: rd_version.is_some_and(|v| v >= 2),
        kwin_scripting,
        palette_source,
    }
}

/// The running KWin's version, which is Plasma's, read from its support
/// information on the session bus. None when there is no KWin to ask.
pub async fn kwin_version() -> Option<String> {
    let conn = zbus::Connection::session().await.ok()?;
    let info: String = conn
        .call_method(
            Some("org.kde.KWin"),
            "/KWin",
            Some("org.kde.KWin"),
            "supportInformation",
            &(),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    info.lines().find_map(|l| {
        l.strip_prefix("KWin version: ")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

/// Opens the portal session, the input channel, the capture stream and the overlay.
pub async fn connect(opts: LinuxOptions) -> Result<Arc<LinuxPlatform>, SetupError> {
    let session = portal::start(SessionOptions {
        source: opts.source,
        restore_token: opts.restore_token.clone(),
        token_file: opts.token_file.clone(),
    })
    .await?;
    if let (Some(token), Some(path)) = (session.restore_token.as_deref(), opts.token_file.as_ref())
    {
        let _ = portal::save_token(path, token);
    }
    let node_id = session.stream.pipe_wire_node_id();
    let capture = pipewire::spawn(
        session
            .pipewire_fd
            .try_clone()
            .map_err(|e| SetupError::Overlay(format!("pipewire fd: {e}")))?,
        node_id,
    )?;
    let eis = crate::eis::connect(
        session
            .eis_fd
            .try_clone()
            .map_err(|e| SetupError::Overlay(format!("eis fd: {e}")))?,
        opts.key_base,
    )?;
    eis.wait_ready(Duration::from_secs(3)).await?;

    let kwin = match kwin::connect(&opts.cache_dir).await {
        Ok(b) => {
            tracing::info!("KWin bridge active: window identity and geometry available");
            Some(Arc::new(b))
        }
        Err(e) => {
            tracing::info!(error = %e, "no KWin bridge; running with reduced introspection");
            None
        }
    };

    let logical = session
        .stream
        .size()
        .map(|(w, h)| (w as u32, h as u32))
        .filter(|(w, h)| *w > 0 && *h > 0);
    let stream_pos = session.stream.position().unwrap_or((0, 0));

    // Wait for the first frame so the overlay can size itself in capture pixels.
    let first = capture
        .slot
        .wait_after(0, Duration::from_secs(5))
        .await
        .ok();
    let pixel = first
        .map(|f| (f.width, f.height))
        .or(logical)
        .unwrap_or((1920, 1080));
    let logical = logical.unwrap_or(pixel);

    let (overlay, events) = if opts.overlay {
        let (tx, rx) = mpsc::channel(16);
        let (palette, _) = crate::theme::choose(&opts.overlay_prefs);
        let options = OverlayOptions {
            logical,
            pixel_size: pixel,
            output_pos: Some(stream_pos),
            prefs: opts.overlay_prefs.clone(),
            palette,
        };
        let overlay = crate::overlay_wayland::spawn(options, tx)
            .map_err(|e| SetupError::Overlay(e.to_string()))?;
        (Some(overlay), rx)
    } else {
        (None, mpsc::channel(1).1)
    };
    let caps = Caps {
        knows_focus: kwin.is_some(),
        knows_windows: kwin.is_some(),
        knows_cursor: kwin.is_some(),
        clickable_overlay: overlay.is_some(),
    };
    Ok(Arc::new(LinuxPlatform {
        slot: capture.slot,
        eis,
        kwin,
        overlay,
        logical,
        stream_pos,
        caps,
        events: Mutex::new(events),
        last_view: Mutex::new(OverlayView::idle()),
        pending_confirm: Arc::new(Mutex::new(None)),
        hover: Duration::from_millis(60),
        session,
    }))
}

impl LinuxPlatform {
    fn scale(&self, frame: &Frame) -> (f64, f64) {
        if self.logical.0 == 0 || self.logical.1 == 0 {
            (1.0, 1.0)
        } else {
            (
                frame.width as f64 / self.logical.0 as f64,
                frame.height as f64 / self.logical.1 as f64,
            )
        }
    }

    fn kwin_state(&self) -> Option<Arc<Mutex<KWinState>>> {
        self.kwin.as_ref().map(|k| k.state())
    }

    fn frame_now(&self) -> Result<Frame, PlatformError> {
        self.slot
            .latest()
            .ok_or(PlatformError::Unavailable("no frame has been captured yet"))
    }

    /// Model-image coordinates to logical screen coordinates.
    fn to_logical(&self, p: Point, geom: &ViewGeom) -> Result<(f64, f64), PlatformError> {
        let frame = self.frame_now()?;
        let cap = geom.to_capture(p);
        let (sx, sy) = self.scale(&frame);
        Ok((
            cap.x as f64 / sx + self.stream_pos.0 as f64,
            cap.y as f64 / sy + self.stream_pos.1 as f64,
        ))
    }

    /// A window's place in the logical coordinates of the captured output.
    /// The agent scales this to pixels itself, once.
    fn logical_rect(&self, w: &kwin::KWinWindow) -> Rect {
        Rect::new(w.x - self.stream_pos.0, w.y - self.stream_pos.1, w.w, w.h)
    }

    /// The same place in capture pixels, for masking.
    fn capture_rect(&self, r: &Rect, frame: &Frame) -> Rect {
        let (sx, sy) = self.scale(frame);
        Rect::new(
            (r.x as f64 * sx).round() as i32,
            (r.y as f64 * sy).round() as i32,
            (r.w as f64 * sx).round() as i32,
            (r.h as f64 * sy).round() as i32,
        )
    }

    fn map_window(&self, w: &kwin::KWinWindow, _frame: &Frame) -> WindowInfo {
        let rect = self.logical_rect(w);
        WindowInfo {
            app_id: Some(w.cls.clone()),
            class: Some(w.cls.clone()),
            title: Some(w.title.clone()),
            pid: Some(w.pid),
            geometry: Some(rect),
        }
    }

    /// True when a point of the captured output lies inside one of wingsuit's
    /// own windows. A click there would land on wingsuit instead of the app.
    fn under_own_window(&self, x: f64, y: f64) -> bool {
        let Some(state) = self.kwin_state() else {
            return false;
        };
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        let (sx, sy) = (x + self.stream_pos.0 as f64, y + self.stream_pos.1 as f64);
        s.windows
            .iter()
            .filter(|w| !w.minimized && kwin::is_ours(w))
            .any(|w| {
                sx >= w.x as f64
                    && sx < (w.x + w.w) as f64
                    && sy >= w.y as f64
                    && sy < (w.y + w.h) as f64
            })
    }

    fn eis_err(&self, e: crate::eis::EisError) -> PlatformError {
        PlatformError::Failed(e.to_string())
    }

    async fn click(&self, x: f64, y: f64, button: u32) -> Result<(), PlatformError> {
        if self.under_own_window(x, y) {
            return Err(PlatformError::Failed(
                "that point is under a wingsuit window, which would take the click itself".into(),
            ));
        }
        self.eis.move_to(x, y).map_err(|e| self.eis_err(e))?;
        tokio::time::sleep(self.hover).await;
        self.eis.button(button, true).map_err(|e| self.eis_err(e))?;
        tokio::time::sleep(Duration::from_millis(24)).await;
        self.eis.button(button, false).map_err(|e| self.eis_err(e))
    }

    /// A drag in parts: move, press, eight steps, release. Without a flag the
    /// parts simply follow each other; with one, every part after the press
    /// is preceded by a check, and a cancelled drag goes back to where it
    /// began and lets go there, which most drop targets take as no drop.
    async fn drag(
        &self,
        from: Point,
        to: Point,
        geom: &ViewGeom,
        cancel: Option<&CancelFlag>,
    ) -> Result<Outcome, PlatformError> {
        let (ax, ay) = self.to_logical(from, geom)?;
        let (bx, by) = self.to_logical(to, geom)?;
        if self.under_own_window(ax, ay) {
            return Err(PlatformError::Failed(
                "that point is under a wingsuit window, which would take the click itself".into(),
            ));
        }
        self.eis.move_to(ax, ay).map_err(|e| self.eis_err(e))?;
        tokio::time::sleep(self.hover).await;
        if cancel.is_some_and(CancelFlag::is_set) {
            return Ok(Outcome::Cancelled);
        }
        self.eis
            .button(crate::eis::BTN_LEFT, true)
            .map_err(|e| self.eis_err(e))?;
        tokio::time::sleep(Duration::from_millis(40)).await;
        let undo = || async move {
            self.eis.move_to(ax, ay).map_err(|e| self.eis_err(e))?;
            tokio::time::sleep(Duration::from_millis(40)).await;
            self.eis
                .button(crate::eis::BTN_LEFT, false)
                .map_err(|e| self.eis_err(e))
        };
        for (x, y) in drag_steps((ax, ay), (bx, by)) {
            if cancel.is_some_and(CancelFlag::is_set) {
                undo().await?;
                return Ok(Outcome::Cancelled);
            }
            self.eis.move_to(x, y).map_err(|e| self.eis_err(e))?;
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        if cancel.is_some_and(CancelFlag::is_set) {
            undo().await?;
            return Ok(Outcome::Cancelled);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        self.eis
            .button(crate::eis::BTN_LEFT, false)
            .map_err(|e| self.eis_err(e))?;
        Ok(Outcome::Injected)
    }

    async fn type_text(&self, text: &str) -> Result<(), PlatformError> {
        for ch in text.chars() {
            let Some(chord) = keys::for_char(ch) else {
                return Err(PlatformError::Failed(format!(
                    "cannot type the character {ch:?} with a US key table"
                )));
            };
            if chord.mods.shift {
                self.eis
                    .key(keys::LEFT_SHIFT, true)
                    .map_err(|e| self.eis_err(e))?;
            }
            self.eis
                .key(chord.code, true)
                .map_err(|e| self.eis_err(e))?;
            tokio::time::sleep(Duration::from_millis(8)).await;
            self.eis
                .key(chord.code, false)
                .map_err(|e| self.eis_err(e))?;
            if chord.mods.shift {
                self.eis
                    .key(keys::LEFT_SHIFT, false)
                    .map_err(|e| self.eis_err(e))?;
            }
        }
        Ok(())
    }

    async fn combo(&self, combo: &str) -> Result<(), PlatformError> {
        let chord = keys::parse(combo).map_err(PlatformError::Failed)?;
        let mods = keys::mod_codes(&chord.mods);
        for code in &mods {
            self.eis.key(*code, true).map_err(|e| self.eis_err(e))?;
        }
        tokio::time::sleep(Duration::from_millis(12)).await;
        self.eis
            .key(chord.code, true)
            .map_err(|e| self.eis_err(e))?;
        tokio::time::sleep(Duration::from_millis(24)).await;
        self.eis
            .key(chord.code, false)
            .map_err(|e| self.eis_err(e))?;
        for code in mods.iter().rev() {
            self.eis.key(*code, false).map_err(|e| self.eis_err(e))?;
        }
        Ok(())
    }

    /// Diagnostic details for 'wingsuit doctor'.
    pub fn telemetry(&self) -> Vec<(String, String)> {
        let mut out = vec![
            (
                "frames received".to_string(),
                self.slot.frames_received().to_string(),
            ),
            (
                "output logical size".to_string(),
                format!("{}x{}", self.logical.0, self.logical.1),
            ),
            (
                "stream position".to_string(),
                format!("{},{}", self.stream_pos.0, self.stream_pos.1),
            ),
            (
                "input channel ready".to_string(),
                self.eis.ready().to_string(),
            ),
            (
                "input regions".to_string(),
                format!("{:?}", self.eis.regions()),
            ),
            ("kwin bridge".to_string(), self.kwin.is_some().to_string()),
            (
                "cursor feed".to_string(),
                match self.kwin_state() {
                    Some(state) => {
                        let fresh = state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .fresh_cursor()
                            .is_some();
                        if fresh {
                            "live".to_string()
                        } else {
                            "one-shot scripts".to_string()
                        }
                    }
                    None => "unavailable".to_string(),
                },
            ),
            ("overlay".to_string(), self.overlay.is_some().to_string()),
        ];
        if let Some(k) = &self.kwin_state() {
            let s = k.lock().unwrap_or_else(|e| e.into_inner());
            out.push(("windows known".to_string(), s.windows.len().to_string()));
        }
        out
    }

    /// Stops casting and removes the bridge script.
    pub async fn shutdown(&self) {
        self.session.close().await;
        if let Some(kwin) = &self.kwin {
            let _ = kwin.unload().await;
        }
        if let Some(overlay) = &self.overlay {
            let _ = overlay.send(OverlayCmd::Clear);
        }
    }

    /// Drains overlay events without blocking, mapped to what the session understands.
    pub fn poll_overlay(&self) -> Vec<wingsuit_core::platform::PlatformEvent> {
        let mut out = Vec::new();
        if let Ok(mut rx) = self.events.lock() {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    OverlayEvent::StopPressed => {
                        out.push(wingsuit_core::platform::PlatformEvent::Stop)
                    }
                    OverlayEvent::PausePressed => {
                        out.push(wingsuit_core::platform::PlatformEvent::TogglePause)
                    }
                    OverlayEvent::OverlayFailed(e) => {
                        out.push(wingsuit_core::platform::PlatformEvent::OverlayFailed(e))
                    }
                    OverlayEvent::Choice(_) | OverlayEvent::Ready => {}
                }
            }
        }
        out
    }

    /// The overlay as last drawn, for status reporting.
    pub fn last_overlay_view(&self) -> OverlayView {
        self.last_view
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[async_trait]
impl Platform for LinuxPlatform {
    fn caps(&self) -> Caps {
        self.caps
    }

    fn logical_size(&self) -> Option<(u32, u32)> {
        Some(self.logical)
    }

    async fn latest_frame(&self) -> Result<Frame, PlatformError> {
        self.frame_now()
    }

    async fn frame_after(&self, seq: u64, timeout: Duration) -> Result<Frame, PlatformError> {
        self.slot.wait_after(seq, timeout).await
    }

    async fn focused_window(&self) -> Result<WindowInfo, PlatformError> {
        let Some(state) = self.kwin_state() else {
            return Ok(WindowInfo::unknown());
        };
        let frame = self.frame_now()?;
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(s.focused()
            .map(|w| self.map_window(w, &frame))
            .unwrap_or_default())
    }

    async fn occluding_windows(&self) -> Result<Vec<Rect>, PlatformError> {
        let Some(state) = self.kwin_state() else {
            return Ok(Vec::new());
        };
        let frame = self.frame_now()?;
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        let bounds = Rect::new(0, 0, frame.width as i32, frame.height as i32);
        let focused = s
            .focused()
            .map(|w| (w.id.as_str(), w.z, self.logical_rect(w)));
        let mut rects = Vec::new();
        for w in s.windows.iter().filter(|w| !w.minimized) {
            let rect = self.logical_rect(w);
            let (above, look_at) = match &focused {
                Some((id, z, look_at)) if w.id != *id => {
                    // A window below the one the agent looks at is hidden by it
                    // wherever they overlap; only what sticks out stays visible.
                    let above = w.z < 0 || *z < 0 || w.z > *z;
                    (above, Some(*look_at))
                }
                Some(_) => continue,
                // Nothing to look at in particular: hide only our own windows.
                None => (kwin::is_ours(w), None),
            };
            if above {
                rects.push(rect);
            } else if let Some(look_at) = look_at {
                rects.extend(rect.minus(&look_at));
            }
        }
        Ok(rects
            .iter()
            .map(|r| self.capture_rect(r, &frame))
            .map(|r| r.intersection(&bounds))
            .filter(|r| !r.is_empty())
            .collect())
    }

    async fn pointer_position(&self) -> Result<Option<Point>, PlatformError> {
        let Some(kwin) = &self.kwin else {
            return Ok(None);
        };
        let frame = self.frame_now()?;
        let (x, y) = kwin
            .cursor()
            .await
            .map_err(|e| PlatformError::Failed(e.to_string()))?;
        let (sx, sy) = self.scale(&frame);
        Ok(Some(Point::new(
            ((x - self.stream_pos.0 as f64) * sx).round() as i32,
            ((y - self.stream_pos.1 as f64) * sy).round() as i32,
        )))
    }

    async fn perform(&self, action: &Action, geom: &ViewGeom) -> Result<(), PlatformError> {
        let button = |b: &MouseButton| match b {
            MouseButton::Left => crate::eis::BTN_LEFT,
            MouseButton::Right => crate::eis::BTN_RIGHT,
            MouseButton::Middle => crate::eis::BTN_MIDDLE,
        };
        match action {
            Action::Move { x, y } => {
                let (lx, ly) = self.to_logical(Point::new(*x, *y), geom)?;
                self.eis.move_to(lx, ly).map_err(|e| self.eis_err(e))
            }
            Action::Click {
                x, y, button: b, ..
            } => {
                let (lx, ly) = self.to_logical(Point::new(*x, *y), geom)?;
                self.click(lx, ly, button(b)).await
            }
            Action::DoubleClick { x, y, .. } => {
                let (lx, ly) = self.to_logical(Point::new(*x, *y), geom)?;
                self.click(lx, ly, crate::eis::BTN_LEFT).await?;
                tokio::time::sleep(Duration::from_millis(70)).await;
                self.eis
                    .button(crate::eis::BTN_LEFT, true)
                    .map_err(|e| self.eis_err(e))?;
                tokio::time::sleep(Duration::from_millis(24)).await;
                self.eis
                    .button(crate::eis::BTN_LEFT, false)
                    .map_err(|e| self.eis_err(e))
            }
            Action::Drag { from, to, .. } => self.drag(*from, *to, geom, None).await.map(|_| ()),
            Action::Type { text, .. } => self.type_text(text).await,
            Action::Key { combo, .. } => self.combo(combo).await,
            Action::Scroll { x, y, dy, dx } => {
                let (lx, ly) = self.to_logical(Point::new(*x, *y), geom)?;
                self.eis.move_to(lx, ly).map_err(|e| self.eis_err(e))?;
                tokio::time::sleep(self.hover).await;
                self.eis
                    .scroll((*dx).clamp(-10, 10), (*dy).clamp(-10, 10))
                    .map_err(|e| self.eis_err(e))
            }
            Action::Zoom {
                x,
                y,
                direction,
                steps,
            } => {
                let (lx, ly) = self.to_logical(Point::new(*x, *y), geom)?;
                self.eis.move_to(lx, ly).map_err(|e| self.eis_err(e))?;
                self.eis
                    .key(keys::LEFT_CTRL, true)
                    .map_err(|e| self.eis_err(e))?;
                tokio::time::sleep(Duration::from_millis(20)).await;
                let steps = (*steps).clamp(1, 5) as i32;
                let dy = if *direction == ZoomDirection::In {
                    -steps
                } else {
                    steps
                };
                self.eis.scroll(0, dy).map_err(|e| self.eis_err(e))?;
                tokio::time::sleep(Duration::from_millis(20)).await;
                self.eis
                    .key(keys::LEFT_CTRL, false)
                    .map_err(|e| self.eis_err(e))
            }
            Action::Wait { .. }
            | Action::Say { .. }
            | Action::Annotate { .. }
            | Action::Done { .. }
            | Action::Ask { .. } => Ok(()),
        }
    }

    async fn perform_cancellable(
        &self,
        action: &Action,
        geom: &ViewGeom,
        cancel: &CancelFlag,
    ) -> Result<Outcome, PlatformError> {
        match action {
            Action::Drag { from, to, .. } => self.drag(*from, *to, geom, Some(cancel)).await,
            other => self.perform(other, geom).await.map(|_| Outcome::Injected),
        }
    }

    async fn show(&self, view: &OverlayView) -> Result<(), PlatformError> {
        *self.last_view.lock().unwrap_or_else(|e| e.into_inner()) = view.clone();
        let Some(overlay) = &self.overlay else {
            return Ok(());
        };
        overlay
            .send(OverlayCmd::Show(view.clone()))
            .map_err(PlatformError::Failed)
    }

    async fn confirm(&self, card: &ConfirmCard) -> Result<ConfirmOption, PlatformError> {
        let Some(overlay) = &self.overlay else {
            return Err(PlatformError::Unavailable(
                "no overlay to confirm on; start wingsuit with the overlay enabled",
            ));
        };
        let (reply, rx) = overlay_wayland::confirm_slot();
        *self
            .pending_confirm
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&reply));
        overlay
            .send(OverlayCmd::Confirm {
                card: card.clone(),
                reply,
            })
            .map_err(PlatformError::Failed)?;
        rx.await.map_err(|_| {
            PlatformError::Failed("the overlay closed before the operator answered".into())
        })
    }

    async fn own_windows_visible(&self) -> bool {
        let Some(state) = self.kwin_state() else {
            return false;
        };
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        s.windows.iter().any(|w| !w.minimized && kwin::is_ours(w))
    }

    fn answer(&self, choice: ConfirmOption) -> bool {
        let slot = std::mem::take(
            &mut *self
                .pending_confirm
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        slot.is_some_and(|reply| overlay_wayland::answer_slot(&reply, choice))
    }

    fn last_view(&self) -> OverlayView {
        self.last_overlay_view()
    }

    fn poll_events(&self) -> Vec<wingsuit_core::platform::PlatformEvent> {
        self.poll_overlay()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_walks_from_its_start_to_its_end_in_eight_steps() {
        let steps = drag_steps((10.0, 20.0), (90.0, -60.0));
        assert_eq!(steps.len(), 8);
        assert_eq!(steps[0], (20.0, 10.0));
        assert_eq!(steps[7], (90.0, -60.0));
        assert!(steps.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 > w[1].1));
    }
}
