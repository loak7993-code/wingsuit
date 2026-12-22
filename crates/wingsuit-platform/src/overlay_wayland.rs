//! Layer-shell overlay: one transparent surface over the captured output that
//! takes pointer and keyboard input only on the status bar and the decision
//! card. Everything else passes through to the apps underneath.

use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::io::FromRawFd;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::{
    self, ZxdgOutputManagerV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    self, Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};
use wingsuit_core::ui::{ConfirmCard, ConfirmOption, OverlayPrefs, OverlayView};
use wingsuit_overlay::{Hit, Renderer};

#[derive(Debug, thiserror::Error)]
pub enum OverlayError {
    #[error("wayland error: {0}")]
    Wayland(String),
    #[error(
        "the compositor does not support the wlr-layer-shell protocol, so the overlay cannot be shown"
    )]
    NoLayerShell,
    #[error("{0}")]
    Other(String),
}

fn wl<E: std::fmt::Display>(e: E) -> OverlayError {
    OverlayError::Wayland(e.to_string())
}

/// What the agent asks the overlay to do.
pub enum OverlayCmd {
    Show(OverlayView),
    Clear,
    Confirm {
        card: ConfirmCard,
        reply: ConfirmReply,
    },
}

/// Linux key codes, as wl_keyboard and libei send them. The X11 offset of 8
/// is a thing of X11: here Space is 57, not 65.
mod key {
    pub const ESC: u32 = 1;
    pub const E: u32 = 18;
    pub const T: u32 = 20;
    pub const Y: u32 = 21;
    pub const ENTER: u32 = 28;
    pub const N: u32 = 49;
    pub const SPACE: u32 = 57;
}

/// The option a pressed key picks on a pending decision, if any.
fn choice_for_key(card: &ConfirmCard, evdev: u32) -> Option<ConfirmOption> {
    let has = |o| card.options.contains(&o);
    match evdev {
        key::Y if has(ConfirmOption::Approve) => Some(ConfirmOption::Approve),
        key::N if has(ConfirmOption::Deny) => Some(ConfirmOption::Deny),
        key::T if has(ConfirmOption::ApproveForTask) => Some(ConfirmOption::ApproveForTask),
        key::E if has(ConfirmOption::Extend) => Some(ConfirmOption::Extend),
        key::ENTER => card.options.first().copied(),
        key::ESC => Some(ConfirmOption::Stop),
        _ => None,
    }
}

/// What a key does while no decision is pending.
fn bare_key(evdev: u32) -> Option<OverlayEvent> {
    match evdev {
        key::SPACE => Some(OverlayEvent::PausePressed),
        key::ESC => Some(OverlayEvent::StopPressed),
        _ => None,
    }
}

/// Where the answer to a pending decision goes. The overlay's buttons and the
/// chat window share it; whoever answers first wins.
pub type ConfirmReply = Arc<Mutex<Option<oneshot::Sender<ConfirmOption>>>>;

/// A fresh reply slot with its receiving end.
pub fn confirm_slot() -> (ConfirmReply, oneshot::Receiver<ConfirmOption>) {
    let (tx, rx) = oneshot::channel();
    (Arc::new(Mutex::new(Some(tx))), rx)
}

/// Hands a decision to whoever is waiting. False when it was already answered.
pub fn answer_slot(slot: &ConfirmReply, choice: ConfirmOption) -> bool {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    guard.take().is_some_and(|tx| tx.send(choice).is_ok())
}

/// What the operator did on the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayEvent {
    Ready,
    OverlayFailed(String),
    PausePressed,
    StopPressed,
    Choice(ConfirmOption),
}

/// A handle the async side uses to drive the overlay.
pub struct OverlayHandle {
    tx: Sender<OverlayCmd>,
    wake: OwnedFd,
}

impl OverlayHandle {
    pub fn send(&self, cmd: OverlayCmd) -> Result<(), String> {
        self.tx
            .send(cmd)
            .map_err(|_| "the overlay thread has exited".to_string())?;
        // SAFETY: writing 8 bytes to a non-blocking eventfd; errors only mean it was already signalled.
        unsafe {
            let one: u64 = 1;
            let _ = libc::write(
                self.wake.as_raw_fd(),
                &one as *const u64 as *const libc::c_void,
                8,
            );
        }
        Ok(())
    }
}

pub struct OverlayOptions {
    /// Logical size of the output to cover.
    pub logical: (u32, u32),
    /// Pixel size of the capture, which is what the renderer draws in.
    pub pixel_size: (u32, u32),
    /// Logical position of that output, to pick the right one.
    pub output_pos: Option<(i32, i32)>,
    pub prefs: OverlayPrefs,
    pub palette: wingsuit_core::ui::Palette,
}

#[derive(Debug)]
struct OutputData {
    wl: WlOutput,
    xdg: Option<ZxdgOutputV1>,
    logical_pos: (i32, i32),
    logical_size: (u32, u32),
    scale: i32,
    name: String,
    ready: bool,
}

struct ShmImage {
    _fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
    _pool: WlShmPool,
    buffers: Vec<WlBuffer>,
    /// Which buffer was attached last; we alternate so the compositor never reads a buffer we write.
    next: usize,
    released: Vec<bool>,
}

// SAFETY: the mapping is only touched from the overlay thread.
unsafe impl Send for ShmImage {}

impl Drop for ShmImage {
    fn drop(&mut self) {
        // SAFETY: ptr and len came from a successful mmap.
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

impl ShmImage {
    fn new(
        shm: &WlShm,
        qh: &QueueHandle<OverlayState>,
        width: u32,
        height: u32,
        count: usize,
    ) -> Result<Self, OverlayError> {
        let stride = width as usize * 4;
        let len = stride * height as usize;
        // SAFETY: memfd_create returns a new fd or -1; ftruncate sets its size; mmap maps it.
        let fd = unsafe {
            let fd = libc::memfd_create(c"wingsuit-overlay".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return Err(OverlayError::Other(format!(
                    "memfd_create failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            if libc::ftruncate(fd, (len * count) as libc::off_t) != 0 {
                let e = std::io::Error::last_os_error();
                libc::close(fd);
                return Err(OverlayError::Other(format!("ftruncate failed: {e}")));
            }
            OwnedFd::from_raw_fd(fd)
        };
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len * count,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(OverlayError::Other(format!(
                "mmap failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let pool = shm.create_pool(fd.as_fd(), (len * count) as i32, qh, ());
        let mut buffers = Vec::new();
        for i in 0..count {
            let buffer = pool.create_buffer(
                (i * len) as i32,
                width as i32,
                height as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
                qh,
                (),
            );
            buffers.push(buffer);
        }
        Ok(ShmImage {
            _fd: fd,
            ptr: ptr as *mut u8,
            len,
            _pool: pool,
            buffers,
            next: 0,
            released: vec![true; count],
        })
    }

    fn write(&mut self, argb: &[u8]) -> Result<usize, OverlayError> {
        if argb.len() != self.len {
            return Err(OverlayError::Other(
                "rendered image size changed mid-frame".into(),
            ));
        }
        let index = self.next % self.buffers.len();
        self.next += 1;
        // SAFETY: the mapping covers len * count bytes; index < count.
        unsafe {
            std::ptr::copy_nonoverlapping(argb.as_ptr(), self.ptr.add(index * self.len), self.len);
        }
        Ok(index)
    }
}

struct OverlayState {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    shell: Option<ZwlrLayerShellV1>,
    seat: Option<WlSeat>,
    viewporter: Option<WpViewporter>,
    xdg_output_manager: Option<ZxdgOutputManagerV1>,
    outputs: Vec<OutputData>,
    surface: Option<WlSurface>,
    layer: Option<ZwlrLayerSurfaceV1>,
    viewport: Option<WpViewport>,
    configured: bool,
    logical: (u32, u32),
    pixel_size: (u32, u32),
    renderer: Option<Renderer>,
    view: OverlayView,
    pending: Option<(ConfirmCard, ConfirmReply)>,
    image: Option<ShmImage>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    keyboard_focus: bool,
    focus: Option<usize>,
    press: Option<(i32, i32, Option<Hit>)>,
    /// A motion is under way and the next frame is due shortly.
    animating: bool,
    rx: Receiver<OverlayCmd>,
    events: tokio::sync::mpsc::Sender<OverlayEvent>,
}

impl OverlayState {
    fn emit(&self, event: OverlayEvent) {
        let _ = self.events.try_send(event);
    }

    /// Pointer coordinates are logical; the renderer draws in capture pixels.
    fn to_buffer(&self, x: f64, y: f64) -> (i32, i32) {
        let (lw, lh) = self.logical;
        let (px_w, px_h) = self.pixel_size;
        (
            (x * px_w as f64 / lw.max(1) as f64).round() as i32,
            (y * px_h as f64 / lh.max(1) as f64).round() as i32,
        )
    }

    fn apply(&mut self, cmd: OverlayCmd, qh: &QueueHandle<Self>) -> Result<(), OverlayError> {
        match cmd {
            OverlayCmd::Show(view) => {
                if view.state.is_visible() {
                    self.view = view;
                } else {
                    self.view = OverlayView::idle();
                }
                self.draw(qh)?;
            }
            OverlayCmd::Clear => {
                self.view = OverlayView::idle();
                self.draw(qh)?;
            }
            OverlayCmd::Confirm { card, reply } => {
                self.pending = Some((card.clone(), reply));
                self.focus = Some(0);
                let mut view = self.view.clone();
                view.state = wingsuit_core::ui::State::Decision;
                view.headline = card.title.clone();
                view.detail = None;
                view.confirm = Some(card);
                self.view = view;
                self.draw(qh)?;
            }
        }
        Ok(())
    }

    fn resolve(
        &mut self,
        choice: ConfirmOption,
        qh: &QueueHandle<Self>,
    ) -> Result<(), OverlayError> {
        if let Some((_, reply)) = self.pending.take() {
            answer_slot(&reply, choice);
            self.emit(OverlayEvent::Choice(choice));
        }
        self.focus = None;
        self.view = OverlayView::idle();
        self.draw(qh)
    }

    fn on_hit(&mut self, hit: Hit, qh: &QueueHandle<Self>) -> Result<(), OverlayError> {
        match hit {
            Hit::Stop => {
                if self.pending.is_some() {
                    return self.resolve(ConfirmOption::Stop, qh);
                }
                self.emit(OverlayEvent::StopPressed);
            }
            Hit::Pause => {
                if self.pending.is_some() {
                    return Ok(());
                }
                self.emit(OverlayEvent::PausePressed);
            }
            Hit::Button(option) => return self.resolve(option, qh),
        }
        Ok(())
    }

    fn on_key(&mut self, evdev: u32, qh: &QueueHandle<Self>) -> Result<(), OverlayError> {
        if let Some((card, _)) = &self.pending {
            if let Some(choice) = choice_for_key(card, evdev) {
                return self.resolve(choice, qh);
            }
            return Ok(());
        }
        match bare_key(evdev) {
            Some(OverlayEvent::PausePressed) => self.emit(OverlayEvent::PausePressed),
            Some(OverlayEvent::StopPressed) => self.emit(OverlayEvent::StopPressed),
            _ => {}
        }
        Ok(())
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) -> Result<(), OverlayError> {
        let (Some(surface), Some(renderer)) = (self.surface.as_ref(), self.renderer.as_mut())
        else {
            return Ok(());
        };
        if !self.configured {
            return Ok(());
        }
        if self.image.is_none() {
            return Ok(());
        }
        let (pw, ph) = self.pixel_size;
        let rendered = renderer.render(&self.view, pw, ph, self.focus);
        self.animating = renderer.animating();
        let argb = rendered.to_argb8888();
        let image = self.image.as_mut().expect("checked above");
        let index = image.write(&argb)?;
        let buffer = image.buffers[index].clone();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        // Only the bar and the card take input.
        let layout = renderer.layout(&self.view, pw, ph);
        let region = self
            .compositor
            .as_ref()
            .expect("bound at startup")
            .create_region(qh, ());
        for r in layout.input_regions() {
            region.add(r.x, r.y, r.w, r.h);
        }
        surface.set_input_region(Some(&region));
        region.destroy();
        surface.commit();
        Ok(())
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for OverlayState {
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCompositor, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wayland_client::protocol::wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlShm, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlShmPool, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wayland_client::protocol::wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlBuffer, ()> for OverlayState {
    fn event(
        state: &mut Self,
        buffer: &WlBuffer,
        event: wayland_client::protocol::wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_buffer::Event::Release = event
            && let Some(image) = &mut state.image
            && let Some(i) = image.buffers.iter().position(|b| b == buffer)
        {
            image.released[i] = true;
        }
    }
}
impl Dispatch<WlSurface, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wayland_client::protocol::wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlRegion, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WlRegion,
        _: wayland_client::protocol::wl_region::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlSeat, ()> for OverlayState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wayland_client::protocol::wl_seat::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_seat::Event::Capabilities { capabilities } = event {
            if let Ok(caps) = capabilities.into_result() {
                use wayland_client::protocol::wl_seat::Capability;
                if caps.contains(Capability::Pointer) && state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                }
                if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                }
            }
            let _ = conn;
        }
    }
}
impl Dispatch<WlPointer, ()> for OverlayState {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let Some(renderer) = state.renderer.as_mut() else {
            return;
        };
        let layout = { renderer.layout(&state.view, state.pixel_size.0, state.pixel_size.1) };
        match event {
            wl_pointer::Event::Button {
                button, state: btn, ..
            } => {
                let Some((x, y, hit)) = state.press else {
                    return;
                };
                let _ = (x, y);
                if button != 0x110 {
                    return;
                }
                if let wayland_client::WEnum::Value(wl_pointer::ButtonState::Released) = btn
                    && let Some(hit) = hit
                {
                    let _ = state.on_hit(hit, qh);
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                let (x, y) = state.to_buffer(surface_x, surface_y);
                state.press = Some((x, y, layout.hit(x, y)));
            }
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                let (x, y) = state.to_buffer(surface_x, surface_y);
                state.press = Some((x, y, layout.hit(x, y)));
            }
            wl_pointer::Event::Leave { .. } => state.press = None,
            _ => {}
        }
    }
}
impl Dispatch<WlKeyboard, ()> for OverlayState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                if key_state == wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed) {
                    // wl_keyboard already sends Linux key codes. Subtracting
                    // the X11 offset here turned Space into N, which is Deny.
                    let _ = state.on_key(key, qh);
                }
            }
            wl_keyboard::Event::Enter { .. } => {
                state.keyboard_focus = true;
                if state.focus.is_none() && state.pending.is_some() {
                    state.focus = Some(0);
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                state.keyboard_focus = false;
                state.focus = None;
            }
            wl_keyboard::Event::Keymap { fd, .. } => {
                drop(fd);
            }
            _ => {}
        }
    }
}
impl Dispatch<WlOutput, usize> for OverlayState {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Scale { factor } => o.scale = factor,
            wl_output::Event::Done => o.ready = true,
            _ => {}
        }
        let _ = output;
    }
}
impl Dispatch<ZxdgOutputV1, usize> for OverlayState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => o.logical_pos = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                o.logical_size = (width as u32, height as u32)
            }
            zxdg_output_v1::Event::Name { name } => o.name = name,
            _ => {}
        }
    }
}
impl Dispatch<ZwlrLayerSurfaceV1, ()> for OverlayState {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                layer.ack_configure(serial);
                state.configured = true;
                let _ = state.draw(qh);
            }
            zwlr_layer_surface_v1::Event::Closed => {
                tracing::warn!("the compositor closed the overlay surface");
            }
            _ => {}
        }
    }
}
impl Dispatch<WpViewporter, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: wayland_protocols::wp::viewporter::client::wp_viewporter::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WpViewport, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: wayland_protocols::wp::viewporter::client::wp_viewport::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrLayerShellV1, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZxdgOutputManagerV1, ()> for OverlayState {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: zxdg_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Starts the overlay thread.
pub fn spawn(
    opts: OverlayOptions,
    events: tokio::sync::mpsc::Sender<OverlayEvent>,
) -> Result<OverlayHandle, OverlayError> {
    let (tx, rx) = std::sync::mpsc::channel();
    // SAFETY: eventfd either returns a new fd or -1.
    let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if wake < 0 {
        return Err(OverlayError::Other("eventfd failed".into()));
    }
    let wake = unsafe { OwnedFd::from_raw_fd(wake) };
    let handle = OverlayHandle {
        tx,
        wake: wake
            .try_clone()
            .map_err(|e| OverlayError::Other(e.to_string()))?,
    };
    std::thread::Builder::new()
        .name("wingsuit-overlay".into())
        .spawn(move || {
            let failed = match run(opts, events.clone(), rx, wake) {
                Ok(()) => return,
                Err(e) => e.to_string(),
            };
            tracing::error!(error = %failed, "overlay thread ended");
            let _ = events.try_send(OverlayEvent::OverlayFailed(failed));
        })
        .map_err(|e| OverlayError::Other(e.to_string()))?;
    Ok(handle)
}

fn run(
    opts: OverlayOptions,
    events: tokio::sync::mpsc::Sender<OverlayEvent>,
    rx: Receiver<OverlayCmd>,
    wake: OwnedFd,
) -> Result<(), OverlayError> {
    let conn = Connection::connect_to_env().map_err(wl)?;
    let (globals, mut queue) = registry_queue_init::<OverlayState>(&conn).map_err(wl)?;
    let qh = queue.handle();
    let theme = wingsuit_overlay::Theme::blend(&opts.palette, &opts.prefs);
    let mut state = OverlayState {
        compositor: None,
        shm: None,
        shell: None,
        seat: None,
        viewporter: None,
        xdg_output_manager: None,
        outputs: Vec::new(),
        surface: None,
        layer: None,
        viewport: None,
        configured: false,
        logical: opts.logical,
        pixel_size: opts.pixel_size,
        renderer: Some(Renderer::new(theme, &opts.prefs)),
        view: OverlayView::idle(),
        pending: None,
        image: None,
        pointer: None,
        keyboard: None,
        keyboard_focus: false,
        focus: None,
        press: None,
        animating: false,
        rx,
        events,
    };
    state.compositor = Some(
        globals
            .bind::<WlCompositor, _, _>(&qh, 1..=6, ())
            .map_err(wl)?,
    );
    state.shm = Some(globals.bind::<WlShm, _, _>(&qh, 1..=1, ()).map_err(wl)?);
    state.shell = match globals.bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=5, ()) {
        Ok(s) => Some(s),
        Err(_) => return Err(OverlayError::NoLayerShell),
    };
    state.seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).ok();
    state.viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    state.xdg_output_manager = globals
        .bind::<ZxdgOutputManagerV1, _, _>(&qh, 1..=3, ())
        .ok();

    // Bind every output so the overlay lands on the one that is being captured.
    let names: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == "wl_output")
            .map(|g| (g.name, g.version.min(4)))
            .collect()
    });
    for (name, version) in names {
        let output: WlOutput = globals.registry().bind::<WlOutput, usize, OverlayState>(
            name,
            version,
            &qh,
            state.outputs.len(),
        );
        state.outputs.push(OutputData {
            wl: output.clone(),
            xdg: None,
            logical_pos: (0, 0),
            logical_size: (0, 0),
            scale: 1,
            name: String::new(),
            ready: false,
        });
        if let Some(mgr) = &state.xdg_output_manager {
            let xdg = mgr.get_xdg_output(&output, &qh, state.outputs.len() - 1);
            state.outputs.last_mut().expect("just pushed").xdg = Some(xdg);
        }
    }
    // Two roundtrips: the first delivers wl_output state, the second the xdg_output details.
    queue.roundtrip(&mut state).map_err(wl)?;
    queue.roundtrip(&mut state).map_err(wl)?;

    let chosen = state
        .outputs
        .iter()
        .position(|o| Some(o.logical_pos) == opts.output_pos && o.logical_size.0 > 0)
        .or_else(|| {
            state
                .outputs
                .iter()
                .position(|o| o.logical_size == opts.logical && o.logical_size.0 > 0)
        })
        .unwrap_or(0);
    let logical = state
        .outputs
        .get(chosen)
        .map(|o| o.logical_size)
        .filter(|l| l.0 > 0)
        .unwrap_or(opts.logical);
    if logical.0 == 0 {
        state.logical = opts.logical;
    } else {
        state.logical = logical;
    }

    let surface = state
        .compositor
        .as_ref()
        .expect("bound")
        .create_surface(&qh, ());
    let layer = state.shell.as_ref().expect("checked").get_layer_surface(
        &surface,
        state.outputs.get(chosen).map(|o| &o.wl),
        Layer::Overlay,
        "wingsuit".to_string(),
        &qh,
        (),
    );
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_exclusive_zone(-1);
    layer.set_size(state.logical.0, state.logical.1);
    if let Some(viewporter) = &state.viewporter {
        let viewport = viewporter.get_viewport(&surface, &qh, ());
        viewport.set_destination(state.logical.0 as i32, state.logical.1 as i32);
        viewport.set_source(
            0.0,
            0.0,
            state.pixel_size.0 as f64,
            state.pixel_size.1 as f64,
        );
        state.viewport = Some(viewport);
    } else {
        let s = (state.pixel_size.0 / state.logical.0.max(1)).clamp(1, 4) as i32;
        surface.set_buffer_scale(s);
    }
    surface.commit();
    queue.roundtrip(&mut state).map_err(wl)?;

    state.image = Some(ShmImage::new(
        state.shm.as_ref().expect("bound"),
        &qh,
        state.pixel_size.0,
        state.pixel_size.1,
        2,
    )?);
    state.surface = Some(surface);
    state.layer = Some(layer);
    state.draw(&qh)?;
    state.emit(OverlayEvent::Ready);

    let wake_fd = wake.as_raw_fd();
    loop {
        conn.flush().map_err(wl)?;
        loop {
            match state.rx.try_recv() {
                Ok(cmd) => state.apply(cmd, &qh)?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        queue.dispatch_pending(&mut state).map_err(wl)?;
        let guard = queue.prepare_read();
        let wayland_fd = guard.as_ref().map(|g| g.connection_fd());
        let mut fds = [
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wayland_fd.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // While a motion runs the next frame is due in 16 ms; otherwise wait for an event.
        let timeout = if state.animating { 16 } else { -1 };
        // SAFETY: poll only reads the two pollfd entries we just built.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
        if ready < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(OverlayError::Other(format!("poll failed: {e}")));
        }
        if fds[0].revents & libc::POLLIN != 0 {
            let mut buf: u64 = 0;
            // SAFETY: reading from the non-blocking eventfd.
            unsafe {
                let _ = libc::read(wake_fd, &mut buf as *mut u64 as *mut libc::c_void, 8);
            }
        }
        if fds[1].revents & libc::POLLIN != 0
            && let Some(guard) = guard
        {
            guard.read().map_err(wl)?;
        }
        if ready == 0 && state.animating {
            state.draw(&qh)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(options: &[ConfirmOption]) -> ConfirmCard {
        ConfirmCard {
            title: "Send an email?".into(),
            body: "click Send".into(),
            context: None,
            why: None,
            options: options.to_vec(),
            tone: wingsuit_core::ui::Tone::Decision,
        }
    }

    #[test]
    fn keys_map_to_the_options_they_name() {
        let all = card(&[
            ConfirmOption::Approve,
            ConfirmOption::Deny,
            ConfirmOption::ApproveForTask,
            ConfirmOption::Extend,
            ConfirmOption::Stop,
        ]);
        assert_eq!(choice_for_key(&all, key::Y), Some(ConfirmOption::Approve));
        assert_eq!(choice_for_key(&all, key::N), Some(ConfirmOption::Deny));
        // 20 is the T key; 23 is I and must do nothing.
        assert_eq!(
            choice_for_key(&all, key::T),
            Some(ConfirmOption::ApproveForTask)
        );
        assert_eq!(choice_for_key(&all, 23), None);
        assert_eq!(choice_for_key(&all, key::E), Some(ConfirmOption::Extend));
        assert_eq!(choice_for_key(&all, key::ESC), Some(ConfirmOption::Stop));
        assert_eq!(
            choice_for_key(&all, key::ENTER),
            Some(ConfirmOption::Approve)
        );
        let plain = card(&[ConfirmOption::Approve, ConfirmOption::Deny]);
        assert_eq!(choice_for_key(&plain, key::T), None);
        assert_eq!(choice_for_key(&plain, key::SPACE), None);
    }

    #[test]
    fn without_a_card_space_pauses_and_escape_stops() {
        assert_eq!(bare_key(key::SPACE), Some(OverlayEvent::PausePressed));
        assert_eq!(bare_key(key::ESC), Some(OverlayEvent::StopPressed));
        assert_eq!(bare_key(key::N), None);
    }
}
