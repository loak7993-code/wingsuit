//! Input injection over libei, the protocol behind the RemoteDesktop portal on
//! KDE and GNOME. 'reis' is the pure-Rust implementation of the client side.
//!
//! The reis event stream is not Send, so the whole connection lives on one
//! dedicated thread; the async side talks to it through a command channel.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use enumflags2::BitFlags;
use futures::StreamExt;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent};
use tokio::sync::mpsc;

/// Linux button codes as libei expects them.
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

#[derive(Debug, thiserror::Error)]
pub enum EisError {
    #[error("could not set up the input channel: {0}")]
    Setup(String),
    #[error("the compositor closed the input channel")]
    Disconnected,
    #[error("no input device was offered by the compositor")]
    NoDevice,
    #[error("the compositor does not accept input injection on this channel")]
    NotEmulating,
    #[error("the input channel is gone")]
    Gone,
}

#[derive(Debug, Clone)]
struct EiRegion {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct Shared {
    pointer: Option<Device>,
    keyboard: Option<Device>,
    serial: u32,
    emulating: bool,
    regions: Vec<EiRegion>,
    disconnected: bool,
    error: Option<String>,
}

#[derive(Debug)]
enum EisCommand {
    MoveTo(f64, f64),
    Button(u32, bool),
    Scroll(i32, i32),
    Key(u32, bool),
}

/// The sending side of an EI connection.
pub struct EisInput {
    tx: mpsc::UnboundedSender<EisCommand>,
    shared: Arc<Mutex<Shared>>,
    key_base: u32,
}

fn caps() -> BitFlags<DeviceCapability> {
    DeviceCapability::PointerAbsolute
        | DeviceCapability::Pointer
        | DeviceCapability::Keyboard
        | DeviceCapability::Button
        | DeviceCapability::Scroll
}

fn now_micros() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime only writes into the provided struct.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

fn apply(command: EisCommand, shared: &Arc<Mutex<Shared>>, key_base: u32) {
    let s = shared.lock().unwrap_or_else(|e| e.into_inner());
    if s.disconnected || !s.emulating {
        tracing::debug!(command = ?std::mem::discriminant(&command), "ei command dropped: channel not emulating");
        return;
    }
    let serial = s.serial;
    tracing::trace!(command = ?&command, serial, "ei apply");
    match command {
        EisCommand::MoveTo(x, y) => {
            let Some(held) = &s.pointer else {
                tracing::debug!("ei: no pointer device");
                return;
            };
            let Some(abs) = held.interface::<ei::pointer_absolute::PointerAbsolute>() else {
                tracing::debug!(
                    has_abs = held.has_capability(DeviceCapability::PointerAbsolute),
                    "ei: pointer device has no absolute interface"
                );
                return;
            };
            abs.motion_absolute(x as f32, y as f32);
            held.device().frame(serial, now_micros());
        }
        EisCommand::Button(button, press) => {
            let Some(held) = &s.pointer else { return };
            let Some(btn) = held.interface::<ei::button::Button>() else {
                return;
            };
            btn.button(
                button,
                if press {
                    ei::button::ButtonState::Press
                } else {
                    ei::button::ButtonState::Released
                },
            );
            held.device().frame(serial, now_micros());
        }
        EisCommand::Scroll(dx_steps, dy_steps) => {
            let Some(held) = &s.pointer else { return };
            let Some(scroll) = held.interface::<ei::scroll::Scroll>() else {
                return;
            };
            scroll.scroll_discrete(dx_steps * 120, dy_steps * 120);
            scroll.scroll_stop((dx_steps == 0) as u32, (dy_steps == 0) as u32, 0);
            held.device().frame(serial, now_micros());
        }
        EisCommand::Key(code, press) => {
            let Some(held) = &s.keyboard else { return };
            let Some(keyboard) = held.interface::<ei::keyboard::Keyboard>() else {
                return;
            };
            // libei wants the key codes of linux/input-event-codes.h as they are.
            keyboard.key(
                code + key_base,
                if press {
                    ei::keyboard::KeyState::Press
                } else {
                    ei::keyboard::KeyState::Released
                },
            );
            held.device().frame(serial, now_micros());
        }
    }
}

/// Opens the input channel; the handshake runs on the EI thread.
pub fn connect(fd: OwnedFd, key_base: u32) -> Result<Arc<EisInput>, EisError> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let (tx, rx) = mpsc::unbounded_channel();
    let thread_shared = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("wingsuit-eis".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("ei runtime");
            runtime.block_on(async move {
                let ctx = match ei::Context::new(UnixStream::from(fd)) {
                    Ok(ctx) => ctx,
                    Err(e) => {
                        thread_shared.lock().unwrap_or_else(|e| e.into_inner()).error = Some(format!("context: {e}"));
                        return;
                    }
                };
                let (conn, mut events) = match ctx.handshake_tokio("wingsuit", ei::handshake::ContextType::Sender).await {
                    Ok(pair) => pair,
                    Err(e) => {
                        thread_shared.lock().unwrap_or_else(|e| e.into_inner()).error = Some(format!("handshake: {e}"));
                        return;
                    }
                };
                let mut rx = rx;
                let mut regions: Vec<EiRegion> = Vec::new();
                loop {
                    tokio::select! {
                        event = events.next() => {
                            let event = match event {
                                Some(Ok(event)) => event,
                                Some(Err(e)) => {
                                    tracing::warn!(error = %e, "ei event stream failed");
                                    break;
                                }
                                None => break,
                            };
                            match event {
                                EiEvent::SeatAdded(a) => a.seat.bind_capabilities(caps()),
                                EiEvent::DeviceAdded(a) => {
                                    let device = a.device.clone();
                                    regions.extend(device.regions().iter().map(|r| EiRegion { x: r.x, y: r.y, width: r.width, height: r.height }));
                                    let mut s = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
                                    // KDE offers one absolute and one relative pointer device; only the
                                    // absolute one addresses screen coordinates, so it is the one we keep.
                                    if device.has_capability(DeviceCapability::PointerAbsolute) {
                                        s.pointer = Some(device.clone());
                                        s.regions = regions.clone();
                                    }
                                    if device.has_capability(DeviceCapability::Keyboard) {
                                        s.keyboard = Some(device.clone());
                                    }
                                    drop(s);
                                    // Protocol v3 lets the client confirm the device is configured (request "ready").
                                    // v2 has no such request and the compositor disconnects a client that sends it.
                                    if device.device().version() >= 3 {
                                        device.device().ready();
                                    }
                                    tracing::debug!(name = ?device.name(), regions = regions.len(), "ei device added");
                                }
                                EiEvent::DeviceResumed(r) => {
                                    let serial = r.serial;
                                    r.device.device().start_emulating(serial, 1);
                                    let mut sh = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
                                    sh.serial = serial;
                                    sh.emulating = true;
                                    tracing::debug!("ei device resumed");
                                }
                                EiEvent::DeviceStartEmulating(s) => {
                                    let mut sh = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
                                    sh.serial = s.serial;
                                    sh.emulating = true;
                                }
                                EiEvent::DevicePaused(p) => {
                                    let mut sh = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
                                    sh.serial = p.serial;
                                    sh.emulating = false;
                                }
                                EiEvent::DeviceRemoved(d) => {
                                    let mut sh = thread_shared.lock().unwrap_or_else(|e| e.into_inner());
                                    if sh.pointer.as_ref() == Some(&d.device) {
                                        sh.pointer = None;
                                    }
                                    if sh.keyboard.as_ref() == Some(&d.device) {
                                        sh.keyboard = None;
                                    }
                                }
                                EiEvent::Disconnected(d) => {
                                    tracing::warn!(reason = ?d.reason, "ei connection closed by the compositor");
                                    thread_shared.lock().unwrap_or_else(|e| e.into_inner()).disconnected = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        command = rx.recv() => {
                            match command {
                                Some(command) => apply(command, &thread_shared, key_base),
                                None => break,
                            }
                        }
                    }
                    if let Err(e) = conn.flush() {
                        tracing::warn!(error = %e, "ei flush failed");
                    }
                }
                thread_shared.lock().unwrap_or_else(|e| e.into_inner()).disconnected = true;
            });
        })
        .map_err(|e| EisError::Setup(e.to_string()))?;
    Ok(Arc::new(EisInput {
        tx,
        shared,
        key_base,
    }))
}

impl EisInput {
    /// Waits until the compositor handed us a usable pointer and keyboard.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), EisError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(error) = &s.error {
                    return Err(EisError::Setup(error.clone()));
                }
                if s.disconnected {
                    return Err(EisError::Disconnected);
                }
                if s.emulating && s.pointer.is_some() && s.keyboard.is_some() {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(EisError::NoDevice);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn ready(&self) -> bool {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.emulating && s.pointer.is_some()
    }

    /// Regions (x, y, w, h in logical pixels) the pointer may address.
    pub fn regions(&self) -> Vec<(f64, f64, f64, f64)> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.regions
            .iter()
            .map(|r| (r.x as f64, r.y as f64, r.width as f64, r.height as f64))
            .collect()
    }

    fn send(&self, command: EisCommand) -> Result<(), EisError> {
        {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if s.disconnected {
                return Err(EisError::Disconnected);
            }
            if !s.emulating {
                return Err(EisError::NotEmulating);
            }
        }
        self.tx.send(command).map_err(|_| EisError::Gone)
    }

    /// Absolute pointer motion in logical screen coordinates.
    pub fn move_to(&self, x: f64, y: f64) -> Result<(), EisError> {
        self.send(EisCommand::MoveTo(x, y))
    }

    pub fn button(&self, button: u32, press: bool) -> Result<(), EisError> {
        self.send(EisCommand::Button(button, press))
    }

    /// Discrete wheel steps; one step is 120 units, as in libinput.
    pub fn scroll(&self, dx_steps: i32, dy_steps: i32) -> Result<(), EisError> {
        self.send(EisCommand::Scroll(dx_steps, dy_steps))
    }

    /// Presses or releases a key by evdev keycode.
    pub fn key(&self, code: u32, press: bool) -> Result<(), EisError> {
        self.send(EisCommand::Key(code, press))
    }

    /// The keycode offset in use.
    pub fn key_base(&self) -> u32 {
        self.key_base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_mask_covers_what_we_use() {
        let caps = caps();
        assert!(caps.contains(DeviceCapability::PointerAbsolute));
        assert!(caps.contains(DeviceCapability::Keyboard));
        assert!(caps.contains(DeviceCapability::Button));
        assert!(caps.contains(DeviceCapability::Scroll));
        assert!(!caps.contains(DeviceCapability::Touch));
        assert!(now_micros() > 0);
    }
}
