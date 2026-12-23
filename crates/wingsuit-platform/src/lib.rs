//! Linux desktop backends for wingsuit.
//!
//! On Wayland the backend goes through the freedesktop portals for everything
//! that needs the user's consent (capturing the screen, injecting input), uses
//! libei (via the pure-Rust 'reis' implementation) for input, PipeWire for
//! frames, and the KWin scripting bridge on KDE for window identity, geometry
//! and cursor position. Other compositors work with reduced introspection.

pub mod eis;
pub mod frame_slot;
pub mod keys;
pub mod kwin;
pub mod linux;
pub mod overlay_wayland;
pub mod pipewire;
pub mod portal;
pub mod theme;

pub use frame_slot::FrameSlot;
pub use linux::{Environment, LinuxOptions, LinuxPlatform, connect, inspect, kwin_version};
pub use wingsuit_core::platform::PlatformEvent;
