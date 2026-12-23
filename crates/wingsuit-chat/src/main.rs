//! wingsuit-chat: the chat window and the quick bubble for a wingsuit session.
//!
//! A client of the session's control socket. It shows the conversation, sends
//! tasks and answers, and offers a small "type and go" bubble that a global
//! hotkey or `wingsuit bubble` can summon.

#![forbid(unsafe_code)]

mod brand;
mod link;
mod views;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rune::{WindowOptions, WindowSpec};

use link::{Inbox, Link, Shared};

/// The bubble's size, in points.
pub const BUBBLE_W: f32 = 560.0;
/// The canvas the bubble starts on; its window then takes the height of what it holds.
pub const BUBBLE_H: f32 = 94.0;
/// The chat window's initial size, and the smallest it can be resized to.
pub const CHAT_W: f32 = 440.0;
pub const CHAT_H: f32 = 600.0;
pub const CHAT_MIN: (f32, f32) = (340.0, 480.0);
/// Set for `wingsuit bubble`: only the bubble opens, and it quits when dismissed.
static BUBBLE_ONLY: AtomicBool = AtomicBool::new(false);

fn main() {
    let bubble_only = std::env::var("WINGSUIT_MODE").is_ok_and(|mode| mode == "bubble");
    BUBBLE_ONLY.store(bubble_only, Ordering::Relaxed);
    let socket = std::env::var_os("WINGSUIT_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(default_socket);
    let launcher = std::env::var_os("WINGSUIT_LAUNCHER").map(PathBuf::from);
    let shared = Arc::new(Mutex::new(Shared::default()));
    let chat_inbox = Arc::new(Inbox::default());
    let bubble_inbox = Arc::new(Inbox::default());
    let link = Arc::new(Link::new(
        socket,
        launcher,
        shared,
        vec![Arc::clone(&chat_inbox), Arc::clone(&bubble_inbox)],
    ));
    // Snapshots and scripted runs set this so no thread races the picture.
    if std::env::var_os("WINGSUIT_NO_SESSION").is_none() {
        link.start();
    }

    rune::run_windows(move |_displays| {
        let bubble = views::bubble_app(Arc::clone(&link), Arc::clone(&bubble_inbox));
        let bubble_handle = bubble.handle();
        let bubble_options = WindowOptions::default()
            .borderless(true)
            .transparent(true)
            .resizable(false)
            .always_on_top(true)
            .visible(bubble_only);
        let mut windows: Vec<rune::AnyWindowSpec> = vec![
            WindowSpec::from_app("bubble", bubble)
                .options(bubble_options)
                .into(),
        ];
        if !bubble_only {
            windows.push(
                WindowSpec::from_app("chat", views::chat_app(link, chat_inbox, bubble_handle))
                    .into(),
            );
        }
        windows
    });
}

fn default_socket() -> PathBuf {
    wingsuit_core::config::Paths::discover()
        .map(|paths| paths.socket_path())
        .unwrap_or_else(|_| PathBuf::from("wingsuit.sock"))
}
