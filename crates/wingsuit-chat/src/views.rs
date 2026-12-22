//! The two windows: the chat window and the quick bubble.

use std::sync::Arc;

use rune::tok::{self, TextStyle};
use rune::{
    Align, App, AppHandle, AppSpec, CloseResponse, Color, Cx, DisplayTarget, El, KeyEvent,
    OverlayPlacement, ScreenEdge, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text, text_input,
};
use wingsuit_core::ipc::ConfirmInfo;
use wingsuit_core::ui::ConfirmOption;

use crate::link::{Inbox, Line, Link, Shared, Signal, Who};
use crate::{BUBBLE_H, BUBBLE_ONLY, BUBBLE_W};

const BODY: TextStyle = TextStyle::new(15.0, 400.0).lh(21.0);
const BIG: TextStyle = TextStyle::new(17.0, 400.0).lh(24.0);
const TITLE: TextStyle = TextStyle::new(16.0, 600.0);
const LABEL: TextStyle = TextStyle::new(13.0, 500.0);

/// The chord that summons the bubble. "cmd" is Super on Linux.
pub const HOTKEY: &str = "cmd+space";

/// WCAG contrast ratio between two opaque colours. Rune stores linear
/// sRGB, and the ratio is defined on linear light, so no decoding is needed.
pub fn contrast(a: Color, b: Color) -> f32 {
    fn luminance(c: Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }
    let (first, second) = (luminance(a), luminance(b));
    let (high, low) = if first >= second {
        (first, second)
    } else {
        (second, first)
    };
    (high + 0.05) / (low + 0.05)
}

/// Rune's theme plus the one accent, with text colours chosen by measured
/// contrast rather than by eye.
struct Palette {
    t: tok::Theme,
    accent: Color,
    on_accent: Color,
}

impl Palette {
    fn new(dark: bool) -> Self {
        let accent = tok::accent(0, dark);
        let on_accent = if contrast(Color::WHITE, accent) >= 4.5 {
            Color::WHITE
        } else {
            Color::srgb(0x141418)
        };
        Self {
            t: tok::theme(dark),
            accent,
            on_accent,
        }
    }

    fn button(&self, key: &'static str, label: &'static str, primary: bool) -> El {
        let ink = if primary { self.on_accent } else { self.t.text };
        el().key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .h(34.0)
            .px(14.0)
            .radius(10.0)
            .center()
            .fill(if primary {
                self.accent
            } else {
                self.t.control_off
            })
            .child(text(label).font(LABEL).color(ink))
    }
}

fn zoom() -> f32 {
    std::env::var("WINGSUIT_CHAT_ZOOM")
        .ok()
        .and_then(|z| z.parse::<f32>().ok())
        .filter(|z| (0.75..=3.0).contains(z))
        .unwrap_or(1.0)
}

// ---------------------------------------------------------------- chat window

pub struct Chat {
    pub link: Arc<Link>,
    pub inbox: Arc<Inbox>,
    pub input: TextEdit,
    pub bubble: AppHandle<Bubble>,
    pub me: AppHandle<Chat>,
    /// What the footer says about the global hotkey.
    pub hotkey: Option<String>,
    /// A task was running at the previous poll.
    was_busy: bool,
    /// We minimized the window for the agent and have not brought it back.
    stepped_aside: bool,
}

pub fn chat_app(link: Arc<Link>, inbox: Arc<Inbox>, bubble: AppHandle<Bubble>) -> App<Chat> {
    let spec = AppSpec::<Chat> {
        setup: Some(|s: &mut Chat, waker| s.inbox.set_waker(waker)),
        poll: Some(chat_poll),
        scenes: &[
            ("conversation", |s| sample(&s.link, false)),
            ("decision", |s| sample(&s.link, true)),
            ("offline", |s| {
                sample(&s.link, false);
                s.link.edit(|p| p.connected = false);
            }),
        ],
        ..AppSpec::new(
            "wingsuit",
            (crate::CHAT_W, crate::CHAT_H),
            || unreachable!(),
            chat_view,
        )
    };
    let app = App::new(spec);
    let me = app.handle();
    app.init(move || {
        let mut input = TextEdit::new("");
        input.focused = true;
        Chat {
            me,
            link,
            inbox,
            input,
            bubble,
            hotkey: None,
            was_busy: false,
            stepped_aside: false,
        }
    })
    .on_close_request(|_s: &mut Chat, tx: &mut Tx| {
        // The bubble lives in this process, so closing the chat window ends the app.
        tx.quit();
        CloseResponse::Close
    })
}

fn chat_poll(s: &mut Chat, _time: f64, _tx: &mut Tx) -> bool {
    let signals = s.inbox.drain();
    let changed = !signals.is_empty();
    // For tests: WINGSUIT_CHAT_DUMP=file writes the picture after every change.
    if changed && let Some(path) = std::env::var_os("WINGSUIT_CHAT_DUMP") {
        let dump = s.link.picture(|p| {
            format!(
                "status={} confirm={} lines={}\n{}\n",
                p.status(),
                p.confirm.is_some(),
                p.transcript.len(),
                p.transcript
                    .iter()
                    .map(|l| format!("{:?}: {}", l.who, l.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        });
        let _ = std::fs::write(path, dump);
    }
    // While the agent works the window steps aside, so it never covers what
    // the agent looks at or takes one of its clicks. It comes back at the end.
    let busy = s.link.busy();
    if std::env::var_os("WINGSUIT_CHAT_STAY").is_none() {
        if busy && !s.was_busy {
            s.me.minimize();
            s.stepped_aside = true;
        } else if !busy && s.stepped_aside {
            s.me.show();
            s.me.focus();
            s.stepped_aside = false;
        }
    }
    s.was_busy = busy;
    for signal in signals {
        if let Signal::Hotkey(result) = signal {
            s.hotkey = Some(match result {
                Ok(()) => "Super+Space opens the bubble anywhere".into(),
                Err(e) => format!("The hotkey was not set up: {e}"),
            });
        }
    }
    changed
}

fn submit(s: &mut Chat, tx: &mut Tx) {
    let text = s.input.text.trim().to_string();
    if text.is_empty() || !s.link.picture(|p| p.connected) {
        return;
    }
    s.input.clear();
    s.link.ask(&text);
    // Step aside at once: the agent's first look comes within a few hundred
    // milliseconds, before any status update could arrive.
    if std::env::var_os("WINGSUIT_CHAT_STAY").is_none() {
        s.me.minimize();
        s.stepped_aside = true;
    }
    tx.scroll_to_bottom("transcript");
}

/// Registers the global hotkey on request. KDE asks once, in its own dialog,
/// which is why this waits for a click instead of running at startup.
fn bind_hotkey(s: &mut Chat, _tx: &mut Tx) {
    s.hotkey = Some("Waiting for KDE to confirm the shortcut...".into());
    let bubble = s.bubble.clone();
    let inbox = Arc::clone(&s.inbox);
    std::thread::spawn(move || {
        let result = HOTKEY
            .parse::<rune::Shortcut>()
            .map_err(|e| format!("{e:?}"))
            .and_then(|shortcut| {
                bubble
                    .register_shortcut_named(
                        shortcut,
                        "wingsuit.bubble",
                        "Show the wingsuit bubble",
                        show_bubble,
                    )
                    .map_err(|e| format!("{e:?}"))
                    .map(|_| ())
            });
        inbox.push(Signal::Hotkey(result));
    });
}

fn chat_view(s: &Chat, cx: &mut Cx<Chat>) -> El {
    let p = Palette::new(cx.system_dark());
    cx.zoom(zoom());
    let (status, busy, paused, confirm, lines, connected) = s.link.picture(|p| {
        (
            p.status(),
            p.busy(),
            p.paused,
            p.confirm.clone(),
            p.transcript.clone(),
            p.connected,
        )
    });
    let t = &p.t;
    let pill = el()
        .key("status")
        .role("status")
        .label(status.clone())
        .h(28.0)
        .px(12.0)
        .radius(14.0)
        .center()
        .fill(t.control_off)
        .child(text(status).font(LABEL).color(t.text));
    let mut header = row()
        .key("header")
        .role("toolbar")
        .label("wingsuit")
        .w_full()
        .center_y()
        .gap(8.0)
        .child(text("wingsuit").font(TITLE).color(t.text))
        .child(spacer())
        .child(pill);
    if busy {
        header = header
            .child(
                p.button("pause", if paused { "Resume" } else { "Pause" }, false)
                    .on_press(|s: &mut Chat| {
                        s.link.toggle_pause();
                    }),
            )
            .child(p.button("stop", "Stop", false).on_press(|s: &mut Chat| {
                s.link.stop();
            }));
    }
    let mut messages = col().w_full().gap(10.0).py(12.0);
    for (index, line) in lines.iter().enumerate() {
        messages = messages.child(line_row(index, line, &p));
    }
    if let Some(card) = &confirm {
        messages = messages.child(decision_card(card, &p));
    }
    if !connected {
        messages = messages.child(note(
            "The session is not running. It comes back on its own, or start it with: wingsuit chat",
            &p,
        ));
    } else if lines.is_empty() {
        messages = messages.child(note(
            "Type what the agent should do on this desktop. It drives the mouse and keyboard while it works; Pause and Stop are always yours.",
            &p,
        ));
    }
    let transcript = col()
        .key("transcript")
        .role("log")
        .label("Conversation")
        .w_full()
        .grow(1.0)
        .shrink()
        .scroll(ScrollSpec::stick_bottom())
        .scroll_edge_fade(16.0)
        .child(messages);
    let input = text_input(&s.input, BODY)
        .key("composer")
        .label("Message")
        .placeholder("Ask wingsuit...", t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .h(46.0)
        .padding(12.0)
        .radius(12.0)
        .fill(t.card)
        .on_edit(|s: &mut Chat| &mut s.input)
        .on_submit(|s: &mut Chat, tx: &mut Tx| submit(s, tx));
    let send = p
        .button("send", "Send", !s.input.text.trim().is_empty())
        .h(46.0)
        .on_press(|s: &mut Chat, tx: &mut Tx| submit(s, tx));
    let footer = match &s.hotkey {
        Some(line) => text(line.clone())
            .key("hotkey-status")
            .font(LABEL)
            .color(t.text_secondary),
        None => row().w_full().child(
            p.button("hotkey", "Bind Super+Space to the bubble", false)
                .on_press(|s: &mut Chat, tx: &mut Tx| bind_hotkey(s, tx)),
        ),
    };
    col()
        .w_full()
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .fill(t.bg)
        .child(header)
        .child(transcript)
        .child(
            row()
                .key("composer-row")
                .w_full()
                .gap(8.0)
                .child(input)
                .child(send),
        )
        .child(footer)
}

fn line_row(index: usize, line: &Line, p: &Palette) -> El {
    let key = format!("line-{index}");
    let t = &p.t;
    let bubble = |fill| {
        text(line.text.clone())
            .wrap()
            .shrink()
            .font(BODY)
            .color(t.text)
            .padding(10.0)
            .radius(14.0)
            .fill(fill)
    };
    match line.who {
        Who::You => row()
            .key(key)
            .w_full()
            .justify_end()
            .child(bubble(t.control_off)),
        Who::Agent => row().key(key).w_full().child(bubble(t.card)),
        Who::Note => text(line.text.clone())
            .key(key)
            .wrap()
            .font(LABEL)
            .color(t.text_secondary)
            .w_full(),
    }
}

fn note(message: &str, p: &Palette) -> El {
    text(message)
        .wrap()
        .font(LABEL)
        .color(p.t.text_secondary)
        .w_full()
}

fn decision_card(card: &ConfirmInfo, p: &Palette) -> El {
    let t = &p.t;
    let mut body = col()
        .key("decision")
        .role("alert")
        .label(card.title.clone())
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(12.0)
        .fill(t.card)
        .border(1.0, p.accent)
        .child(text(card.title.clone()).font(TITLE).color(t.text))
        .child(text(card.body.clone()).wrap().font(BODY).color(t.text));
    if let Some(context) = &card.context {
        body = body.child(
            text(format!("You asked: {context}"))
                .font(LABEL)
                .color(t.text_secondary),
        );
    }
    if let Some(why) = &card.why {
        body = body.child(text(why.clone()).font(LABEL).color(t.text_secondary));
    }
    let mut buttons = col().w_full().gap(6.0);
    for choice in &card.options {
        let key = match choice {
            ConfirmOption::Approve => "decision-approve",
            ConfirmOption::Deny => "decision-deny",
            ConfirmOption::ApproveForTask => "decision-approve-for-task",
            ConfirmOption::Extend => "decision-extend",
            ConfirmOption::Stop => "decision-stop",
        };
        let choice = *choice;
        buttons = buttons.child(
            p.button(
                key,
                choice.label(),
                matches!(choice, ConfirmOption::Approve),
            )
            .w_full()
            .on_press(move |s: &mut Chat, tx: &mut Tx| {
                s.link.answer(choice);
                tx.scroll_to_bottom("transcript");
            }),
        );
    }
    body.child(buttons)
}

fn sample(link: &Link, decision: bool) {
    let mut shared = link.shared.lock().unwrap_or_else(|e| e.into_inner());
    *shared = Shared {
        connected: true,
        ..Shared::default()
    };
    for (who, text, final_line) in [
        (
            Who::You,
            "open System Settings and go to the Display page",
            false,
        ),
        (
            Who::Agent,
            "Opening System Settings. It took a moment because the window opened on another monitor.",
            false,
        ),
        (
            Who::Agent,
            "The Display page is open. Brightness is at 70%.",
            true,
        ),
        (
            Who::You,
            "turn the brightness down to 40% and check whether night colour is on",
            false,
        ),
    ] {
        shared.push(who, text.to_string(), final_line);
    }
    if decision {
        shared.state = "Needs a decision".into();
        shared.step = 2;
        shared.max_steps = 40;
        shared.elapsed_seconds = 6;
        shared.confirm = Some(ConfirmInfo {
            title: "Change a system setting?".into(),
            body: "Type \"40\" into the brightness field".into(),
            context: Some("turn the brightness down to 40%".into()),
            why: Some("Changes to system settings need your confirmation.".into()),
            options: vec![
                ConfirmOption::Approve,
                ConfirmOption::Deny,
                ConfirmOption::Stop,
            ],
        });
    } else {
        shared.state = "Acting".into();
        shared.headline = "step 1: opening the brightness slider".into();
        shared.step = 1;
        shared.max_steps = 40;
        shared.elapsed_seconds = 3;
    }
}

// ---------------------------------------------------------------- quick bubble

pub struct Bubble {
    pub link: Arc<Link>,
    pub inbox: Arc<Inbox>,
    pub input: TextEdit,
    pub me: AppHandle<Bubble>,
}

pub fn bubble_app(link: Arc<Link>, inbox: Arc<Inbox>) -> App<Bubble> {
    let spec = AppSpec::<Bubble> {
        setup: Some(|s: &mut Bubble, waker| s.inbox.set_waker(waker)),
        poll: Some(|s: &mut Bubble, _time: f64, _tx: &mut Tx| !s.inbox.drain().is_empty()),
        scenes: &[
            ("typing", |s| sample(&s.link, false)),
            ("decision", |s| sample(&s.link, true)),
        ],
        ..AppSpec::new(
            "wingsuit bubble",
            (BUBBLE_W, BUBBLE_H),
            || unreachable!(),
            bubble_view,
        )
    };
    let app = App::new(spec).windowless();
    let me = app.handle();
    app.init(move || {
        let mut input = TextEdit::new("");
        input.focused = true;
        Bubble {
            link,
            inbox,
            input,
            me,
        }
    })
    .on_focus(|_s: &mut Bubble, focused: bool, tx: &mut Tx| {
        if !focused {
            dismiss(tx);
        }
    })
}

/// Puts the bubble at the bottom centre of the primary display with the
/// keyboard on its input.
pub fn show_bubble(s: &mut Bubble, tx: &mut Tx) {
    s.input.focused = true;
    s.me.place(
        DisplayTarget::Primary,
        OverlayPlacement::Edge {
            edge: ScreenEdge::Bottom,
            margin: 72.0,
            align: Align::Center,
            inset: 0.0,
        },
    );
    if let Some(token) = tx.activation_token() {
        s.me.activate(token);
    } else {
        s.me.open();
    }
}

fn dismiss(tx: &mut Tx) {
    if BUBBLE_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        tx.quit();
    } else {
        tx.close_window();
    }
}

fn bubble_submit(s: &mut Bubble, tx: &mut Tx) {
    let text = s.input.text.trim().to_string();
    if text.is_empty() || !s.link.picture(|p| p.connected) {
        return;
    }
    s.input.clear();
    s.link.ask(&text);
    dismiss(tx);
}

fn bubble_view(s: &Bubble, cx: &mut Cx<Bubble>) -> El {
    let p = Palette::new(cx.system_dark());
    cx.zoom(zoom());
    let (head_text, confirm) = s.link.picture(|sh| {
        let head = match &sh.confirm {
            Some(card) => card.title.clone(),
            None if sh.busy() && !sh.headline.is_empty() => sh.headline.clone(),
            None => sh
                .last_agent_line()
                .unwrap_or_else(|| "Ready. Type a task.".into()),
        };
        (head, sh.confirm.clone())
    });
    let t = &p.t;
    let head = text(head_text)
        .key("bubble-head")
        .font(LABEL)
        .color(t.text_secondary)
        .max_lines(1);
    let body = match &confirm {
        Some(card) => {
            let mut buttons = row().key("bubble-choices").w_full().gap(8.0);
            for choice in &card.options {
                let key = match choice {
                    ConfirmOption::Approve => "bubble-approve",
                    ConfirmOption::Deny => "bubble-deny",
                    ConfirmOption::ApproveForTask => "bubble-approve-for-task",
                    ConfirmOption::Extend => "bubble-extend",
                    ConfirmOption::Stop => "bubble-stop",
                };
                let choice = *choice;
                buttons = buttons.child(
                    p.button(
                        key,
                        choice.label(),
                        matches!(choice, ConfirmOption::Approve),
                    )
                    .grow(1.0)
                    .h(40.0)
                    .on_press(move |s: &mut Bubble, tx: &mut Tx| {
                        s.link.answer(choice);
                        dismiss(tx);
                    }),
                );
            }
            buttons
        }
        None => {
            let input = text_input(&s.input, BIG)
                .key("bubble-input")
                .label("Task")
                .placeholder("Ask wingsuit...  Enter sends, Esc closes", t.text_secondary)
                .color(t.text)
                .grow(1.0)
                .h(44.0)
                .padding(12.0)
                .radius(12.0)
                .fill(t.control_off)
                .on_edit(|s: &mut Bubble| &mut s.input)
                .on_input_key(|_s: &mut Bubble, ev: &KeyEvent, tx: &mut Tx| {
                    if matches!(ev.key, rune::Key::Escape) {
                        dismiss(tx);
                        return true;
                    }
                    false
                })
                .on_submit(|s: &mut Bubble, tx: &mut Tx| bubble_submit(s, tx));
            row().key("bubble-input-row").w_full().child(input)
        }
    };
    col()
        .key("bubble")
        .role("dialog")
        .label("wingsuit")
        .w_full()
        .h_full()
        .padding(12.0)
        .gap(8.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(head)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A translucent theme colour as it lands on an opaque one.
    fn over(top: Color, bottom: Color) -> Color {
        Color {
            r: top.r * top.a + bottom.r * (1.0 - top.a),
            g: top.g * top.a + bottom.g * (1.0 - top.a),
            b: top.b * top.a + bottom.b * (1.0 - top.a),
            a: 1.0,
        }
    }

    #[test]
    fn every_text_and_fill_pair_the_windows_use_reaches_aa() {
        for dark in [true, false] {
            let p = Palette::new(dark);
            let control_on_bg = over(p.t.control_off, p.t.bg);
            let control_on_card = over(p.t.control_off, p.t.card);
            for (what, fg, bg) in [
                ("text on bg", p.t.text, p.t.bg),
                ("text on card", p.t.text, p.t.card),
                ("text on a control", p.t.text, control_on_bg),
                ("text in the bubble input", p.t.text, control_on_card),
                ("secondary on bg", p.t.text_secondary, p.t.bg),
                ("secondary on card", p.t.text_secondary, p.t.card),
                ("ink on accent", p.on_accent, p.accent),
            ] {
                assert!(
                    contrast(fg, bg) >= 4.5,
                    "{what} (dark={dark}) is only {:.2}:1",
                    contrast(fg, bg)
                );
            }
        }
    }

    #[test]
    fn contrast_math_matches_the_reference() {
        assert!((contrast(Color::WHITE, Color::BLACK) - 21.0).abs() < 0.01);
        assert!((contrast(Color::srgb(0x767676), Color::WHITE) - 4.54).abs() < 0.02);
    }
}
