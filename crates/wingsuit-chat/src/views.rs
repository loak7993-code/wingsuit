//! The two windows: the chat window and the quick bubble.
//!
//! The chat window is an instrument panel, read from the top down. The rail says what the
//! agent is doing and holds Pause and Stop while it runs. The middle is the conversation and
//! nothing else. The dock at the bottom holds the question that waits for an answer, then
//! the composer. Every colour is chosen in `Palette` by measured contrast.

use std::sync::Arc;
use std::time::Duration;

use rune::tok::{self, TextStyle, motion};
use rune::{
    Align, App, AppHandle, AppSpec, Beat, CloseResponse, Color, Cx, Cycle, DisplayTarget, DotCycle,
    DotCycleDot, Easing, El, Icon, KeyEvent, OverlayPlacement, ScreenEdge, ScrollSpec, Sequence,
    Spring, SpringPair, Stagger, TextEdit, Transition, Tx, auto_grow, col, el, hairline, icon,
    oklch, row, spacer, text, text_input,
};
use wingsuit_core::ipc::ConfirmInfo;
use wingsuit_core::ui::ConfirmOption;

use crate::brand;
use crate::link::{Inbox, Line, Link, Shared, Signal, Who};
use crate::{BUBBLE_H, BUBBLE_ONLY, BUBBLE_W, CHAT_H, CHAT_MIN, CHAT_W};

const BODY: TextStyle = TextStyle::new(15.0, 400.0).lh(21.0);
const BIG: TextStyle = TextStyle::new(17.0, 400.0).lh(24.0);
const TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(21.0);
const LABEL: TextStyle = TextStyle::new(13.0, 500.0).lh(17.0);
const LABEL_BOLD: TextStyle = TextStyle::new(13.0, 600.0).lh(17.0);

/// The chord that summons the bubble. "cmd" is Super on Linux.
pub const HOTKEY: &str = "cmd+space";

/// Space between the window edge and anything else, in points.
const PAD: f32 = 14.0;
const RAIL_H: f32 = 44.0;
/// Below this width the rail drops the headline and keeps the state word.
const ROOMY_WIDTH: f32 = 400.0;
/// How long the result of the hotkey setup stays in the footer, in seconds.
const HOTKEY_NOTE_SECS: f64 = 7.0;
/// How long a new line from the agent keeps its tint before it settles, in seconds.
const MARK_SECS: f64 = 0.5;
/// A bubble's corners. One corner is tighter, on the side the words come from.
const YOURS: [f32; 4] = [18.0, 18.0, 6.0, 18.0];
const AGENT: [f32; 4] = [18.0, 18.0, 18.0, 6.0];
/// How long the bubble takes to fold away before its window closes, in seconds.
const FOLD_SECS: f64 = 0.2;

// ------------------------------------------------------------------ motion

/// A spring pair with no bounce: nothing here should disturb reading.
const SETTLE: SpringPair = SpringPair::new(Spring::smooth(0.34, 0.0), Spring::smooth(0.2, 0.0));

/// A new line rises into place from its own side: yours a little from the right, the
/// agent's from the left.
fn rise(dx: f32) -> Transition {
    Transition::opacity()
        .combined(Transition::offset(dx, 8.0))
        .springs(SETTLE)
}

/// A part of something larger arrives a step after the part before it.
fn arrive() -> Transition {
    Transition::opacity()
        .combined(Transition::offset(0.0, 6.0))
        .springs(SpringPair::new(
            Spring::smooth(0.3, 0.0),
            Spring::smooth(0.18, 0.0),
        ))
}

/// The readout changes by a quick cross-fade: the old word dissolves as the new one
/// sharpens. Both stay faintly present in between, so the rail is never blank between
/// two states that follow each other quickly.
fn swap() -> Transition {
    Transition::blur_replace().springs(SpringPair::new(
        Spring::smooth(0.24, 0.0),
        Spring::smooth(0.16, 0.0),
    ))
}

/// Pause and Stop arrive from the edge of the rail and leave the way they came.
fn from_the_edge() -> Transition {
    Transition::opacity()
        .combined(Transition::offset(14.0, 0.0))
        .springs(SpringPair::new(
            Spring::smooth(0.36, 0.0),
            Spring::smooth(0.16, 0.0),
        ))
}

/// The sign that the agent is on it pops in from below, with a little life in it.
fn pop_in() -> Transition {
    Transition::opacity()
        .combined(Transition::offset(0.0, 4.0))
        .combined(Transition::scale(0.9))
        .springs(SpringPair::new(
            Spring::new(0.4, 0.3),
            Spring::smooth(0.14, 0.0),
        ))
}

/// A question docks: it grows up from where it sits and lands without a bounce.
fn dock() -> Transition {
    Transition::scale(0.97).springs(SpringPair::new(
        Spring::smooth(0.4, 0.0),
        Spring::smooth(0.22, 0.0),
    ))
}

/// The pill of the bubble: whole from the frame it mounts, since its arrival is the
/// one-shot that plays on any frame, and folding away when it goes.
///
/// `asymmetric` takes its springs from its first argument, so an instant entrance
/// would have made the exit instant too. The pair is set here instead.
fn pill_presence() -> Transition {
    Transition::asymmetric(Transition::none(), fold())
        .springs(SpringPair::new(Spring::NONE, Spring::smooth(0.16, 0.0)))
}

/// The bubble folds away before its window closes.
fn fold() -> Transition {
    Transition::opacity()
        .combined(Transition::scale(0.94))
        .combined(Transition::offset(0.0, 10.0))
        .springs(SpringPair::new(
            Spring::smooth(0.2, 0.0),
            Spring::smooth(0.16, 0.0),
        ))
}

fn fade() -> Transition {
    Transition::opacity().springs(SpringPair::new(
        Spring::smooth(0.22, 0.0),
        Spring::smooth(0.16, 0.0),
    ))
}

// One-shot keyframe beats. A one-shot lands at once under Reduce Motion.
// The state dot lights up when the state changes, then rests at its own size.
static LIGHT_UP: &[Beat] = &[
    Beat::new(0.0)
        .scale(0.5)
        .opacity(0.0)
        .easing(Easing::EASE_OUT),
    Beat::new(0.12)
        .scale(1.35)
        .opacity(1.0)
        .easing(Easing::EASE_IN_OUT),
    Beat::new(0.3).scale(1.0),
];

// Arrivals are delayed one-shots rather than entrances. Rune lands an entrance on the
// window's first frame at once, and the empty state and the bubble are both there on
// that frame; a one-shot holds its first beat through its delay on any frame. Each
// holds its last beat afterwards, which is the element's own pose.
// A part of the empty state rises into place.
static ARRIVE: &[Beat] = &[
    Beat::new(0.0).opacity(0.0).translate(0.0, 10.0),
    Beat::new(0.4)
        .opacity(1.0)
        .translate(0.0, 0.0)
        .easing(Easing::EASE_OUT),
];

// The mark grows into place with a little life in it.
static MARK_ARRIVE: &[Beat] = &[
    Beat::new(0.0).opacity(0.0).scale(0.86),
    Beat::new(0.3)
        .opacity(1.0)
        .scale(1.04)
        .easing(Easing::EASE_OUT),
    Beat::new(0.5).scale(1.0).easing(Easing::EASE_IN_OUT),
];

// The bubble comes up from the bottom edge of the screen when it is summoned.
static SUMMON: &[Beat] = &[
    Beat::new(0.0)
        .opacity(0.0)
        .scale(0.9)
        .translate(0.0, 16.0)
        .easing(Easing::EASE_OUT),
    Beat::new(0.32).opacity(1.0).scale(1.02).translate(0.0, 0.0),
    Beat::new(0.5).scale(1.0).easing(Easing::EASE_IN_OUT),
];

// One dot swells and subsides; the three share a clock and start a fifth apart. Each is
// its own square element: Rune stretches a dot grid to fill its box, so one grid in a
// wide box smeared the dots sideways and out of the bubble.
static SWELL: &[(f32, f32)] = &[(0.0, 0.35), (0.5, 1.0), (1.0, 0.35)];

macro_rules! typing_dot {
    ($name:ident, $phase:expr) => {
        static $name: &[DotCycleDot] = &[DotCycleDot {
            x: 0.0,
            y: 0.0,
            size: 7.0,
            radius: 3.5,
            still: 0.55,
            cycle: Some(Cycle {
                period: 1.1,
                phase: $phase,
                stops: SWELL,
                still: 0.55,
                fps: Cycle::DISPLAY_RATE,
            }),
        }];
    };
}
typing_dot!(DOT_FIRST, 0.0);
typing_dot!(DOT_SECOND, 0.18);
typing_dot!(DOT_THIRD, 0.36);

/// One dot of the sign that the agent is on it.
fn dot(p: &Palette, grid: &'static [DotCycleDot]) -> El {
    el().size(7.0, 7.0).dot_cycle(DotCycle {
        view: 7.0,
        color: p.t.text,
        fps: Cycle::DISPLAY_RATE,
        dots: grid,
        essential: false,
    })
}

/// The bare dots, for places that have no bubble to put them in. They take a line's
/// own height, so the bubble holding them is a one-line bubble.
fn typing_dots(p: &Palette) -> El {
    el().w(37.0).h(21.0).center().child(
        row()
            .gap(8.0)
            .child(dot(p, DOT_FIRST))
            .child(dot(p, DOT_SECOND))
            .child(dot(p, DOT_THIRD)),
    )
}
// ------------------------------------------------------------------ colour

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

/// A translucent theme colour as it lands on an opaque one.
fn over(top: Color, bottom: Color) -> Color {
    Color {
        r: top.r * top.a + bottom.r * (1.0 - top.a),
        g: top.g * top.a + bottom.g * (1.0 - top.a),
        b: top.b * top.a + bottom.b * (1.0 - top.a),
        a: 1.0,
    }
}

/// The first candidate that passes, else the last: the candidates run from the
/// brand colour to darker ones, so the last always reads.
fn first_ok(candidates: &[Color], ok: impl Fn(Color) -> bool) -> Color {
    candidates
        .iter()
        .copied()
        .find(|c| ok(*c))
        .unwrap_or(candidates[candidates.len() - 1])
}

/// Rune's theme plus what wingsuit adds, every colour chosen by measurement.
///
/// The logo sets the hue scheme: a sky that runs from deep blue to an amber horizon.
/// Blue is the accent, for your own words and the way forward. Amber means one
/// thing only: the agent needs you. Red appears on one control only, Stop, the
/// one thing that must be found in peripheral vision while the agent drives.
struct Palette {
    t: tok::Theme,
    /// Fills: your bubbles' tint and the Send button.
    accent: Color,
    on_accent: Color,
    /// The accent where it has to read as text or an outline on a surface.
    accent_ink: Color,
    /// The horizon from the logo, dark enough to read as text in this theme.
    horizon: Color,
    /// Stop, and nothing else.
    danger: Color,
    on_danger: Color,
    /// Your bubbles, and the ink on them: the accent, or the first step darker where
    /// white does not read on it.
    you: Color,
    on_you: Color,
    /// An agent's bubble that has just arrived, before it settles to the surface.
    newcomer: Color,
    /// A surface for notes that need attention.
    attention: Color,
}

impl Palette {
    fn new(dark: bool) -> Self {
        let t = tok::theme(dark);
        let accent = tok::accent(0, dark);
        let on_accent = if contrast(Color::WHITE, accent) >= 4.5 {
            Color::WHITE
        } else {
            Color::srgb(0x141418)
        };
        let reads = |c: Color| contrast(c, t.bg) >= 4.5 && contrast(c, t.card) >= 4.5;
        // On a dark surface the way to read is lighter; on a light one, darker.
        let accent_ink = if dark {
            first_ok(
                &[
                    accent,
                    oklch(0.7, 0.14, 256.0),
                    oklch(0.76, 0.12, 256.0),
                    oklch(0.82, 0.1, 256.0),
                ],
                reads,
            )
        } else {
            first_ok(
                &[
                    accent,
                    oklch(0.56, 0.17, 256.0),
                    oklch(0.5, 0.17, 256.0),
                    oklch(0.44, 0.16, 256.0),
                ],
                reads,
            )
        };
        let horizon = first_ok(
            &[
                Color::srgb(0xE3AA5B),
                Color::srgb(0xC98F3F),
                Color::srgb(0xA9722A),
                Color::srgb(0x8A5C1E),
                Color::srgb(0x6F4A16),
            ],
            reads,
        );
        let danger = oklch(0.58, 0.21, 27.0);
        let on_danger = if contrast(Color::WHITE, danger) >= 4.5 {
            Color::WHITE
        } else {
            Color::srgb(0x141418)
        };
        Self {
            you: first_ok(
                &[
                    accent,
                    oklch(0.6, 0.17, 256.0),
                    oklch(0.56, 0.17, 256.0),
                    oklch(0.52, 0.17, 256.0),
                ],
                |c| contrast(Color::WHITE, c) >= 4.5,
            ),
            on_you: Color::WHITE,
            newcomer: over(accent.alpha(if dark { 0.17 } else { 0.13 }), t.card),
            attention: over(horizon.alpha(0.1), t.bg),
            t,
            accent,
            on_accent,
            accent_ink,
            horizon,
            danger,
            on_danger,
        }
    }
}

fn zoom() -> f32 {
    std::env::var("WINGSUIT_CHAT_ZOOM")
        .ok()
        .and_then(|z| z.parse::<f32>().ok())
        .filter(|z| (0.75..=3.0).contains(z))
        .unwrap_or(1.0)
}

// ------------------------------------------------------------------ parts

#[derive(Clone, Copy)]
enum Look {
    /// An answer to a question: ink and a line, no fill.
    Outline(Color),
    /// Pause beside Stop: the same shape, a lighter line.
    Rail,
    /// A second-row choice: muted, with a hairline so it still reads as a control.
    Quiet,
    Danger,
}

fn option_key(choice: ConfirmOption) -> &'static str {
    match choice {
        ConfirmOption::Approve => "approve",
        ConfirmOption::Deny => "deny",
        ConfirmOption::ApproveForTask => "approve-for-task",
        ConfirmOption::Extend => "extend",
        ConfirmOption::Stop => "stop",
    }
}

/// A button. Hover and press change the fill and the brightness, never the colour
/// alone, and a press scales it down so the hand feels the click. A button whose
/// label changes while it stays, Pause and Resume, dissolves one word into the other.
fn button(
    p: &Palette,
    key: String,
    label: &'static str,
    look: Look,
    glyph: Option<&'static Icon>,
    swaps_label: bool,
) -> El {
    let t = &p.t;
    let (fill, ink, border, hover) = match look {
        Look::Outline(ink) => (
            Color::TRANSPARENT,
            ink,
            ink.alpha(0.45),
            Some(t.text.alpha(0.08)),
        ),
        Look::Rail => (
            Color::TRANSPARENT,
            t.text,
            t.text.alpha(0.26),
            Some(t.text.alpha(0.08)),
        ),
        Look::Quiet => (
            Color::TRANSPARENT,
            t.text_secondary,
            t.text.alpha(0.16),
            Some(t.text.alpha(0.08)),
        ),
        // Stop keeps its red under the pointer: hover_fill would replace it, so it
        // brightens and dims instead.
        Look::Danger => (p.danger, p.on_danger, Color::TRANSPARENT, None),
    };
    let words = format!("{key}-word-{label}");
    let mut b = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(34.0)
        .px(12.0)
        .radius(10.0)
        .center()
        .gap(6.0)
        .fill(fill)
        .border(1.0, border)
        .press_scale(0.96);
    match hover {
        Some(hover) => {
            b = b.hover_fill(hover).press_fill(t.text.alpha(0.14));
        }
        None => b = b.hover_brightness(1.12).press_brightness(0.86),
    }
    if let Some(glyph) = glyph {
        b = b.child(icon(glyph, 11.0).color(ink));
    }
    if swaps_label {
        b.child(
            text(label)
                .key(words)
                .font(LABEL_BOLD)
                .color(ink)
                .transition(swap()),
        )
    } else {
        b.child(text(label).font(LABEL_BOLD).color(ink))
    }
}
/// The answers to a question. Approve and Deny are the same button with different
/// words: in a tool that gates risky actions, "Allow" must not be the one that shines.
/// Whatever else is on offer sits apart, muted. In one row for the bubble, stacked for
/// the window.
fn choices<S: 'static>(
    card: &ConfirmInfo,
    p: &Palette,
    prefix: &str,
    answer: fn(&mut S, ConfirmOption, &mut Tx),
    one_row: bool,
) -> El {
    let has = |want: ConfirmOption| card.options.contains(&want).then_some(want);
    let go = has(ConfirmOption::Approve).or_else(|| has(ConfirmOption::Extend));
    let no = has(ConfirmOption::Deny);
    let key = |choice: ConfirmOption| format!("{prefix}-{}", option_key(choice));
    let press = |choice: ConfirmOption, b: El| {
        b.on_press(move |s: &mut S, tx: &mut Tx| answer(s, choice, tx))
    };
    let mut main = row()
        .key(format!("{prefix}-choices"))
        .w_full()
        .gap(8.0)
        .pt(2.0);
    if let Some(choice) = go {
        main = main.child(press(
            choice,
            button(
                p,
                key(choice),
                choice.label(),
                Look::Outline(p.t.text),
                None,
                false,
            )
            .grow(1.0),
        ));
    }
    if let Some(choice) = no {
        main = main.child(press(
            choice,
            button(
                p,
                key(choice),
                choice.label(),
                Look::Outline(p.t.text),
                None,
                false,
            )
            .grow(1.0),
        ));
    }
    let rest = card
        .options
        .iter()
        .copied()
        .filter(|choice| Some(*choice) != go && Some(*choice) != no)
        .map(|choice| {
            let b = button(p, key(choice), choice.label(), Look::Quiet, None, false);
            // Each hugs its words: a second-row choice is a pill, not another box.
            press(choice, if one_row { b } else { b.self_start() })
        })
        .collect::<Vec<_>>();
    if rest.is_empty() {
        return main;
    }
    if one_row {
        main.children(rest)
    } else {
        col()
            .w_full()
            .gap(8.0)
            .child(main)
            .child(col().w_full().gap(2.0).children(rest))
    }
}
/// A question from the agent, waiting at the bottom of the window. It is not part of
/// the conversation: it is the thing to answer now, so it never scrolls away.
///
/// It unfolds in reading order, the question first and the answers last, so nobody
/// reaches a button before they have read what it is for.
fn decision<S: 'static>(
    card: &ConfirmInfo,
    p: &Palette,
    answer: fn(&mut S, ConfirmOption, &mut Tx),
) -> El {
    let t = &p.t;
    let mut parts: Vec<(&str, El)> = vec![
        (
            "decision-title",
            text(card.title.clone())
                .font(TITLE)
                .color(t.text)
                .wrap()
                .w_full(),
        ),
        (
            "decision-body",
            text(card.body.clone())
                .font(BODY)
                .color(t.text)
                .wrap()
                .w_full(),
        ),
    ];
    if let Some(context) = &card.context {
        parts.push((
            "decision-context",
            text(format!("You asked: {context}"))
                .font(LABEL)
                .color(t.text_secondary)
                .wrap()
                .w_full(),
        ));
    }
    if let Some(why) = &card.why {
        parts.push((
            "decision-why",
            text(why.clone())
                .font(LABEL)
                .color(t.text_secondary)
                .wrap()
                .w_full(),
        ));
    }
    parts.push((
        "decision-answers",
        choices::<S>(card, p, "decision", answer, false),
    ));
    let stagger = Stagger::new(0.05);
    let count = parts.len();
    let mut body = col()
        .key("decision")
        .role("alert")
        .label(card.title.clone())
        .w_full()
        .gap(10.0)
        .padding(13.0)
        .radius(14.0)
        .fill(t.card)
        .border(1.5, p.horizon)
        .transition(dock())
        // The composer is still sliding down out of this space; showing the card at
        // once drew it over the composer for a few frames.
        .enter_delay(0.1);
    for (index, (key, part)) in parts.into_iter().enumerate() {
        body = body.child(
            part.key(key)
                .transition(arrive())
                .enter_delay(stagger.delay(index, count)),
        );
    }
    body
}
// ---------------------------------------------------------------- chat window

/// What the rail, the strip along the top, says about the session.
#[derive(Debug, Clone, PartialEq)]
enum Rail {
    /// Nothing runs; the word is Ready, Done or Stopped.
    Ready(String),
    Working {
        word: String,
        headline: String,
        paused: bool,
    },
    /// A decision waits for the operator.
    Waiting,
    /// No session yet. One may be starting for us.
    Connecting { starting: bool },
    /// No session answers, and none is coming on its own.
    Offline,
}

fn rail_of(sh: &Shared) -> Rail {
    if !sh.connected {
        return if sh.gave_up {
            Rail::Offline
        } else {
            Rail::Connecting {
                starting: sh.starting,
            }
        };
    }
    if sh.busy() && sh.confirm.is_some() {
        return Rail::Waiting;
    }
    if sh.busy() {
        return Rail::Working {
            word: sh.status(),
            headline: sh.headline.clone(),
            paused: sh.paused,
        };
    }
    Rail::Ready(sh.status())
}

/// Everything the window draws from, read from the session once per frame.
struct Picture {
    rail: Rail,
    lines: Vec<Line>,
    confirm: Option<ConfirmInfo>,
}

fn picture(link: &Link) -> Picture {
    link.picture(|sh| Picture {
        rail: rail_of(sh),
        lines: sh.transcript.clone(),
        confirm: sh.confirm.clone(),
    })
}

pub struct Chat {
    pub link: Arc<Link>,
    pub inbox: Arc<Inbox>,
    pub input: TextEdit,
    pub bubble: AppHandle<Bubble>,
    pub me: AppHandle<Chat>,
    /// What the footer says about the global hotkey, if anything.
    pub hotkey: Option<String>,
    /// When that note has said enough.
    hotkey_until: Option<f64>,
    /// The hotkey was set up during this run.
    hotkey_bound: bool,
    /// Step aside while the agent works, so the window never covers what it looks at.
    pub step_aside: bool,
    /// A task was running at the previous poll.
    was_busy: bool,
    /// We minimized the window for the agent and have not brought it back.
    stepped_aside: bool,
    /// A question was docked at the previous poll.
    had_card: bool,
    /// The first poll has looked at the transcript.
    primed: bool,
    /// The newest line seen, and the newest one seen while the window was on screen.
    seen_upto: u64,
    read_upto: u64,
    /// Lines from the agent to mark as new, each until its band starts to leave.
    fresh: Vec<(u64, f64)>,
}

pub fn chat_app(link: Arc<Link>, inbox: Arc<Inbox>, bubble: AppHandle<Bubble>) -> App<Chat> {
    chat_app_with(
        link,
        inbox,
        bubble,
        std::env::var_os("WINGSUIT_CHAT_STAY").is_none(),
    )
}

pub fn chat_app_with(
    link: Arc<Link>,
    inbox: Arc<Inbox>,
    bubble: AppHandle<Bubble>,
    step_aside: bool,
) -> App<Chat> {
    let spec = AppSpec::<Chat> {
        setup: Some(|s: &mut Chat, waker| s.inbox.set_waker(waker)),
        poll: Some(chat_poll),
        scenes: &[
            ("conversation", |s| sample(&s.link, Sample::Conversation)),
            ("decision", |s| sample(&s.link, Sample::Decision)),
            ("empty", |s| sample(&s.link, Sample::Empty)),
            ("paused", |s| sample(&s.link, Sample::Paused)),
            ("offline", |s| sample(&s.link, Sample::Offline)),
            ("connecting", |s| sample(&s.link, Sample::Connecting)),
        ],
        min_size: Some(CHAT_MIN),
        ..AppSpec::new("wingsuit", (CHAT_W, CHAT_H), || unreachable!(), chat_view)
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
            hotkey_until: None,
            hotkey_bound: false,
            step_aside,
            was_busy: false,
            stepped_aside: false,
            had_card: false,
            primed: false,
            seen_upto: 0,
            read_upto: 0,
            fresh: Vec::new(),
        }
    })
    .on_close_request(|_s: &mut Chat, tx: &mut Tx| {
        // The bubble lives in this process, so closing the chat window ends the app.
        tx.quit();
        CloseResponse::Close
    })
}

impl Chat {
    /// Marks the agent's lines that arrived since the last look, for a moment.
    /// Nothing is marked on the first look: the window is not saying that history is news.
    ///
    /// Returns whether the set changed. A mark that has just ended needs a frame to leave
    /// on; one that has just begun came with a session update, which asked for its own.
    fn note_fresh(&mut self, time: f64) -> bool {
        let lines = self.link.picture(|p| p.transcript.clone());
        let before = self.fresh.len();
        if self.primed {
            for line in lines
                .iter()
                .filter(|l| l.who == Who::Agent && l.id > self.seen_upto)
            {
                self.fresh.push((line.id, time + MARK_SECS));
            }
        }
        self.primed = true;
        if let Some(last) = lines.last() {
            self.seen_upto = self.seen_upto.max(last.id);
            if !self.stepped_aside {
                self.read_upto = self.seen_upto;
            }
        }
        self.fresh.retain(|(_, until)| *until > time);
        self.fresh.len() != before
    }

    /// Back after a task: the agent's lines from while the window was away are marked, so the
    /// eye finds what is new before anything else. Only the last few.
    fn mark_what_was_missed(&mut self, time: f64) {
        let read_upto = self.read_upto;
        let missed: Vec<u64> = self.link.picture(|p| {
            p.transcript
                .iter()
                .filter(|l| l.who == Who::Agent && l.id > read_upto)
                .map(|l| l.id)
                .collect::<Vec<_>>()
        });
        for id in missed.into_iter().rev().take(3) {
            if !self.fresh.iter().any(|(seen, _)| *seen == id) {
                self.fresh.push((id, time + MARK_SECS));
            }
        }
    }
}

fn chat_poll(s: &mut Chat, time: f64, tx: &mut Tx) -> bool {
    let signals = s.inbox.drain();
    let mut changed = !signals.is_empty();
    let from_session = signals
        .iter()
        .any(|signal| matches!(signal, Signal::Update));
    // For tests: WINGSUIT_CHAT_DUMP=file writes the picture after every change.
    if changed && let Some(path) = std::env::var_os("WINGSUIT_CHAT_DUMP") {
        let dump = s.link.picture(|p| {
            format!(
                "status={} confirm={} lines={} step={}/{} {}s paused={}\n{}\n",
                p.status(),
                p.confirm.is_some(),
                p.transcript.len(),
                p.step,
                p.max_steps,
                p.elapsed_seconds,
                p.paused,
                p.transcript
                    .iter()
                    .map(|l| format!("{:?}: {}", l.who, l.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        });
        let _ = std::fs::write(path, dump);
    }
    // While the agent works the window steps aside, so it never covers what the
    // agent looks at or takes one of its clicks. It comes back at the end.
    let busy = s.link.busy();
    let has_card = s.link.picture(|p| p.confirm.is_some());
    let mut came_back = false;
    if s.step_aside {
        if busy && !s.was_busy {
            s.me.minimize();
            s.stepped_aside = true;
        } else if !busy && s.stepped_aside {
            s.me.show();
            s.me.focus();
            s.stepped_aside = false;
            came_back = true;
        }
    }
    s.was_busy = busy;
    let band_changed = s.note_fresh(time);
    changed |= band_changed;
    if came_back {
        s.mark_what_was_missed(time);
    }
    for signal in signals {
        if let Signal::Hotkey(result) = signal {
            let (bound, note) = match result {
                Ok(()) => (true, "Super+Space opens the bubble anywhere".into()),
                Err(e) => (false, format!("The hotkey was not set up: {e}")),
            };
            s.hotkey_bound = bound;
            s.hotkey = Some(note);
            s.hotkey_until = Some(time + HOTKEY_NOTE_SECS);
            tx.wake_after(Duration::from_secs(HOTKEY_NOTE_SECS as u64));
        }
    }
    if s.hotkey_until.is_some_and(|until| time >= until) {
        s.hotkey = None;
        s.hotkey_until = None;
        changed = true;
    }
    if from_session || came_back || band_changed {
        // The session's news is no input of this window's, so Rune would land it at
        // once. It should arrive instead: the rail changes, rows rise in, the question
        // docks, and a band that has ended leaves on its fade.
        tx.animated();
        if has_card != s.had_card {
            // The dock grows or shrinks under the transcript, which rides its edge.
            tx.follow_edge();
            s.had_card = has_card;
        }
    }
    changed
}
fn submit(s: &mut Chat, tx: &mut Tx) {
    let text = s.input.text.trim().to_string();
    // A press that cannot be sent keeps its words; the link says why in the transcript.
    if !s.link.ask(&text) {
        return;
    }
    s.input.clear();
    // Step aside at once: the agent's first look comes within a few hundred
    // milliseconds, before any status update could arrive.
    if s.step_aside {
        s.me.minimize();
        s.stepped_aside = true;
    }
    tx.scroll_to_bottom("transcript");
}

fn answer_chat(s: &mut Chat, choice: ConfirmOption, tx: &mut Tx) {
    s.link.answer(choice);
    // Back to typing: the question is answered, and the next thing to say is yours.
    tx.focus("composer", false);
}

/// Registers the global hotkey on request. KDE asks once, in its own dialog,
/// which is why this waits for a click instead of running at startup.
fn bind_hotkey(s: &mut Chat, _tx: &mut Tx) {
    s.hotkey = Some("Waiting for KDE to confirm the shortcut...".into());
    s.hotkey_until = None;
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
    cx.focus_ring(2.0, 2.0, p.accent);
    // Enter presses whatever has focus, as a button on a web page does.
    cx.press_on_return();
    let roomy = cx.window_width() >= ROOMY_WIDTH;
    let pic = picture(&s.link);
    let online = matches!(
        pic.rail,
        Rail::Ready(_) | Rail::Working { .. } | Rail::Waiting
    );
    let empty = pic.lines.is_empty() && pic.confirm.is_none();
    let middle = match (&pic.rail, empty) {
        (Rail::Connecting { starting }, _) => note_state(
            &p,
            Lead::Working,
            if *starting {
                "Starting the session..."
            } else {
                "Connecting to the session..."
            },
            "The first one takes a few seconds to reach the desktop.",
        ),
        (Rail::Offline, true) => note_state(
            &p,
            Lead::Glyph(&brand::UNPLUGGED),
            "The session is not running.",
            "wingsuit keeps trying. To start it yourself, run wingsuit chat in a terminal.",
        ),
        (_, true) if !matches!(pic.rail, Rail::Working { .. }) => empty_state(&p),
        _ => transcript(&pic, &p, &s.fresh),
    };
    let mut dock = col()
        .key("dock")
        .w_full()
        .gap(8.0)
        .px(PAD)
        .pt(10.0)
        .pb(12.0);
    if matches!(pic.rail, Rail::Offline) && !empty {
        dock = dock.child(offline_banner(&p));
    }
    if let Some(card) = &pic.confirm {
        dock = dock.child(decision::<Chat>(card, &p, answer_chat));
    }
    dock = dock.child(composer(s, &p, online));
    if let Some(footer) = footer(s, &p) {
        dock = dock.child(footer);
    }
    // The dock grows and shrinks on this spring; the transcript rides its edge.
    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.t.bg)
        .motion(motion::CALM)
        .child(rail(&p, &pic.rail, roomy))
        .child(middle)
        .child(hairline(p.t.separator))
        .child(dock)
}

/// The strip along the top: the mark, the state, what the agent is doing, and the
/// two controls that are always yours while it runs.
///
/// The readout is keyed by what it says, so a change of state dissolves the old word
/// into the new one and blinks the dot instead of swapping the text in place. A state
/// change is the main event on this instrument; the eye should be pulled to it.
fn rail(p: &Palette, state: &Rail, roomy: bool) -> El {
    let t = &p.t;
    let (dot, word, ink) = match state {
        Rail::Ready(word) => (t.text_secondary, word.clone(), t.text_secondary),
        Rail::Working { word, paused, .. } => (
            if *paused { t.text_secondary } else { p.accent },
            word.clone(),
            t.text,
        ),
        Rail::Waiting => (p.horizon, "Waiting for you".to_string(), p.horizon),
        Rail::Connecting { .. } => (t.text_secondary, "Connecting".to_string(), t.text_secondary),
        Rail::Offline => (p.horizon, "Not connected".to_string(), p.horizon),
    };
    let said = match state {
        Rail::Ready(word) => format!("ready-{word}"),
        Rail::Working { word, .. } => format!("working-{word}"),
        Rail::Waiting => "waiting".to_string(),
        Rail::Connecting { starting } => format!("connecting-{starting}"),
        Rail::Offline => "offline".to_string(),
    };
    let mut bar = row()
        .key("rail")
        .role("toolbar")
        .label("wingsuit")
        .w_full()
        .h(RAIL_H)
        .px(PAD)
        .gap(9.0)
        .center_y()
        .child(brand::mark(22.0))
        .child(
            el().key(format!("dot-{said}"))
                .size(7.0, 7.0)
                .radius(4.0)
                .fill(dot)
                .sequence(Sequence::new(LIGHT_UP).release()),
        )
        .child(
            row()
                .key("status")
                .role("status")
                .label(word.clone())
                .child(
                    text(word)
                        .key(format!("word-{said}"))
                        .font(LABEL_BOLD)
                        .color(ink)
                        .transition(swap()),
                ),
        );
    match state {
        Rail::Working {
            headline, paused, ..
        } => {
            if !headline.is_empty() && roomy {
                bar = bar.child(
                    text(headline.clone())
                        .key(format!("headline-{headline}"))
                        .font(LABEL)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help(headline.clone())
                        .transition(Transition::blur_replace()),
                );
            } else {
                bar = bar.child(spacer());
            }
            bar = bar
                .child(
                    button(
                        p,
                        "pause".to_string(),
                        if *paused { "Resume" } else { "Pause" },
                        Look::Rail,
                        Some(if *paused {
                            &brand::RESUME
                        } else {
                            &brand::PAUSE
                        }),
                        true,
                    )
                    .h(30.0)
                    .transition(from_the_edge())
                    .on_press(|s: &mut Chat| {
                        s.link.toggle_pause();
                    }),
                )
                .child(
                    button(
                        p,
                        "stop".to_string(),
                        "Stop",
                        Look::Danger,
                        Some(&brand::STOP),
                        false,
                    )
                    .h(30.0)
                    .transition(from_the_edge())
                    .on_press(|s: &mut Chat| {
                        s.link.stop();
                    }),
                );
        }
        _ => bar = bar.child(spacer()),
    }
    bar
}

/// One bubble. Eight points above and below a line, fourteen inside each end: about
/// one and three quarter lines tall for one line, the proportion chat apps share.
fn bubble(words: String, fill: Color, ink: Color, corners: [f32; 4], settle: Spring) -> El {
    text(words)
        .wrap()
        .shrink()
        .font(BODY)
        .color(ink)
        .px(14.0)
        .py(8.0)
        .corners(corners)
        .fill(fill)
        .motion(settle)
}
/// One line of the conversation. Both sides speak in bubbles of the same proportions:
/// yours in the accent on the right, the agent's on the surface on the left. Lines from
/// the same speaker sit close, and a change of speaker opens a gap, so the eye groups
/// the exchange without labels.
///
/// A line is keyed by its own id, never by its place: when old lines go, the rest keep
/// their ids and nothing replays. A new line from the agent arrives tinted, and settles.
fn message(line: &Line, next: Option<Who>, p: &Palette, marked: bool) -> El {
    let key = format!("line-{}", line.id);
    let after = match (line.who, next) {
        (_, None) => 0.0,
        (Who::Note, _) | (_, Some(Who::Note)) => 8.0,
        (who, Some(next)) if who == next => 4.0,
        _ => 12.0,
    };
    match line.who {
        Who::You => row()
            .key(key)
            .w_full()
            .justify_end()
            .pl(56.0)
            .mb(after)
            .transition(rise(10.0))
            .child(bubble(
                line.text.clone(),
                p.you,
                p.on_you,
                YOURS,
                Spring::smooth(0.3, 0.0),
            )),
        Who::Agent => {
            // A line that has just arrived is tinted, and settles to the surface on
            // its colour spring once the mark ends.
            let fill = if marked { p.newcomer } else { p.t.card };
            row()
                .key(key)
                .w_full()
                .pr(28.0)
                .mb(after)
                .transition(rise(-6.0))
                .child(bubble(
                    line.text.clone(),
                    fill,
                    p.t.text,
                    AGENT,
                    Spring::smooth(0.9, 0.0),
                ))
        }
        Who::Note => text(line.text.clone())
            .key(key)
            .wrap()
            .font(LABEL)
            .color(p.t.text_secondary)
            .w_full()
            .mb(after)
            .transition(rise(0.0)),
    }
}

fn transcript(pic: &Picture, p: &Palette, fresh: &[(u64, f64)]) -> El {
    let working = matches!(pic.rail, Rail::Working { paused: false, .. });
    let marked = |id: u64| fresh.iter().any(|(line, _)| *line == id);
    let mut messages = col().w_full().pt(10.0).pb(8.0).px(PAD);
    for (index, line) in pic.lines.iter().enumerate() {
        let next = pic.lines.get(index + 1).map(|l| l.who);
        messages = messages.child(message(line, next, p, marked(line.id)));
    }
    if working {
        messages = messages.child(
            row()
                .key("typing-row")
                .w_full()
                .pr(28.0)
                .transition(pop_in())
                .child(
                    // An agent's bubble one line tall, holding the dots in place of words.
                    // A round pill with faint dots read as a button.
                    el().key("typing")
                        .role("progressbar")
                        .label("wingsuit is working on it")
                        .h(37.0)
                        .px(14.0)
                        .corners(AGENT)
                        .fill(p.t.card)
                        .center()
                        .child(typing_dots(p)),
                ),
        );
    }
    col()
        .key("transcript")
        .role("log")
        .label("Conversation")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_edge_fade(18.0)
        .child(messages)
}
/// What leads a centred note: the dots while something is still happening, a glyph
/// when nothing is.
enum Lead {
    Working,
    Glyph(&'static Icon),
}

/// A centred message for a window that has nothing else to show: why, and what to do.
fn note_state(p: &Palette, lead: Lead, title: &str, body: &str) -> El {
    let head = match lead {
        Lead::Working => typing_dots(p),
        Lead::Glyph(glyph) => el()
            .size(44.0, 44.0)
            .radius(22.0)
            .fill(p.t.control_off)
            .center()
            .child(icon(glyph, 20.0).color(p.t.text_secondary)),
    };
    col()
        .key("state")
        .role("status")
        .label(title)
        .w_full()
        .grow(1.0)
        .shrink()
        .center()
        .gap(12.0)
        .px(28.0)
        .pb(24.0)
        .child(head)
        .child(text(title).font(BIG).color(p.t.text).wrap().center())
        .child(
            text(body)
                .font(BODY)
                .color(p.t.text_secondary)
                .wrap()
                .center(),
        )
}

/// The first run: the mark, the question the window asks, and what to expect. It
/// introduces itself one part at a time.
fn empty_state(p: &Palette) -> El {
    let step = Stagger::new(0.09);
    col()
        .key("empty")
        .w_full()
        .grow(1.0)
        .shrink()
        .center()
        .gap(12.0)
        .px(28.0)
        .pb(24.0)
        .child(
            brand::mark(116.0)
                .key("empty-mark")
                .sequence(Sequence::new(MARK_ARRIVE).delay(0.06)),
        )
        .child(
            text("What should it do on this desktop?")
                .key("empty-title")
                .font(BIG)
                .color(p.t.text)
                .wrap()
                .center()
                .sequence(Sequence::new(ARRIVE).delay(f64::from(step.delay(1, 3)) + 0.14)),
        )
        .child(
            text("Describe a task or ask a question. While it works it drives the mouse and keyboard; Pause and Stop are always yours.")
                .key("empty-body")
                .font(BODY)
                .color(p.t.text_secondary)
                .wrap()
                .center()
                .sequence(Sequence::new(ARRIVE).delay(f64::from(step.delay(2, 3)) + 0.14)),
        )
}
/// Why nothing can be sent, in the place where you would type.
fn offline_banner(p: &Palette) -> El {
    let t = &p.t;
    row()
        .key("offline")
        .role("alert")
        .label("The session is not running")
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(14.0)
        .fill(p.attention)
        .border(1.0, p.horizon.alpha(0.6))
        .transition(fade())
        .child(icon(&brand::UNPLUGGED, 18.0).color(p.horizon))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text("The session is not running")
                        .font(LABEL_BOLD)
                        .color(t.text)
                        .wrap(),
                )
                .child(
                    text("wingsuit keeps trying. To start it yourself, run wingsuit chat in a terminal.")
                        .font(LABEL)
                        .color(t.text)
                        .wrap(),
                ),
        )
}

/// The composer grows with what you type, up to six lines; Enter sends and
/// Shift+Enter starts a new line. It takes words even while the session is away, so
/// nothing typed is lost; only sending waits. Send is a plain muted glyph until there
/// is something to send, so the accent appears only when the button can act.
fn composer(s: &Chat, p: &Palette, online: bool) -> El {
    let t = &p.t;
    let can_send = online && !s.input.text.trim().is_empty();
    let field = text_input(&s.input, BODY)
        .key("composer")
        .label("Message")
        .placeholder("Ask wingsuit...", t.text_secondary)
        .color(t.text)
        .padding(13.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .on_edit(|s: &mut Chat| &mut s.input)
        .on_submit(|s: &mut Chat, tx: &mut Tx| submit(s, tx));
    let input = auto_grow(field, 1, 6).grow(1.0).min_w(0.0);
    let mut send = el()
        .key("send")
        .role("button")
        .label("Send")
        .focusable(true)
        .disabled(!can_send)
        .size(40.0, 40.0)
        .radius(20.0)
        .center()
        // The fill and the glyph change colour on a spring as the first letter lands.
        .motion(Spring::smooth(0.3, 0.0))
        .fill(if can_send {
            p.accent
        } else {
            Color::TRANSPARENT
        })
        .child(icon(&brand::SEND, 18.0).color(if can_send {
            p.on_accent
        } else {
            t.text_secondary
        }));
    if can_send {
        send = send
            .hover_scale(1.06)
            .hover_brightness(1.12)
            .press_brightness(0.86)
            .press_scale(0.94)
            .on_press(|s: &mut Chat, tx: &mut Tx| submit(s, tx));
    }
    row()
        .key("composer-row")
        .w_full()
        .gap(8.0)
        .child(input)
        .child(send.self_end())
}

/// One quiet line: how to reach the bubble from anywhere, until it is set up.
/// Once it is, the line says so for a moment and then gives the space back.
fn footer(s: &Chat, p: &Palette) -> Option<El> {
    let t = &p.t;
    match &s.hotkey {
        Some(line) => Some(
            text(line.clone())
                .key("hotkey-status")
                .font(LABEL)
                .color(t.text_secondary)
                .wrap()
                .w_full(),
        ),
        None if s.hotkey_bound => None,
        None => Some(
            text("Bind Super+Space to the bubble")
                .key("hotkey")
                .role("button")
                .label("Bind Super+Space to the bubble")
                .focusable(true)
                .font(LABEL)
                .color(p.accent_ink)
                .px(2.0)
                .py(3.0)
                .radius(6.0)
                .hover_fill(t.text.alpha(0.08))
                .on_press(|s: &mut Chat, tx: &mut Tx| bind_hotkey(s, tx)),
        ),
    }
}

// ---------------------------------------------------------------- quick bubble

pub struct Bubble {
    pub link: Arc<Link>,
    pub inbox: Arc<Inbox>,
    pub input: TextEdit,
    pub me: AppHandle<Bubble>,
    /// The input has the keyboard, so it shows the accent.
    input_focused: bool,
    /// Counted up each time the bubble is summoned. Its content is keyed by it, so
    /// every summons mounts afresh and arrives.
    summoned: u32,
    /// When the window should close: once the bubble has folded away.
    closing: Option<f64>,
    /// Frames left until a summons takes effect, so the content mounts while the window
    /// is on screen and arrives, rather than in the frame it opens.
    arrive_in: Option<u32>,
}

/// Closes the bubble's window, or the whole app when it was started only for the bubble.
fn close(tx: &mut Tx) {
    if BUBBLE_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        tx.quit();
    } else {
        tx.close_window();
    }
}

/// The bubble folds away first, then its window goes.
fn dismiss(s: &mut Bubble, tx: &mut Tx) {
    if s.closing.is_some() {
        return;
    }
    s.input.focused = false;
    // On the clock the poll reads, not the animation time.
    s.closing = Some(tx.clock() + FOLD_SECS);
    tx.wake_after(Duration::from_millis((FOLD_SECS * 1000.0) as u64 + 40));
}

pub fn bubble_app(link: Arc<Link>, inbox: Arc<Inbox>) -> App<Bubble> {
    let spec = AppSpec::<Bubble> {
        setup: Some(|s: &mut Bubble, waker| s.inbox.set_waker(waker)),
        poll: Some(|s: &mut Bubble, time: f64, tx: &mut Tx| {
            let changed = !s.inbox.drain().is_empty();
            if let Some(left) = s.arrive_in {
                if left == 0 {
                    s.arrive_in = None;
                    s.summoned = s.summoned.wrapping_add(1);
                } else {
                    s.arrive_in = Some(left - 1);
                }
            }
            if s.closing.is_some_and(|at| time >= at) {
                s.closing = None;
                close(tx);
            }
            changed
        }),
        scenes: &[
            ("typing", |s| sample(&s.link, Sample::Conversation)),
            ("decision", |s| sample(&s.link, Sample::Decision)),
            ("empty", |s| sample(&s.link, Sample::Empty)),
        ],
        ..AppSpec::new(
            "wingsuit bubble",
            (BUBBLE_W, BUBBLE_H),
            || unreachable!(),
            bubble_view,
        )
    };
    // The window is as tall as what it holds: shorter for the input, taller for a
    // question, and never with room to spare under either.
    let app = App::new(spec).windowless().fit_content_height();
    let me = app.handle();
    app.init(move || {
        let mut input = TextEdit::new("");
        input.focused = true;
        Bubble {
            link,
            inbox,
            input,
            me,
            input_focused: false,
            summoned: 0,
            closing: None,
            arrive_in: None,
        }
    })
    .on_focus(|s: &mut Bubble, focused: bool, tx: &mut Tx| {
        if focused {
            // Back under the pointer before it finished folding away: it stays.
            s.closing = None;
        } else {
            dismiss(s, tx);
        }
    })
}
/// Puts the bubble at the bottom centre of the primary display with the
/// keyboard on its input. Its content is keyed anew, so it arrives.
pub fn show_bubble(s: &mut Bubble, tx: &mut Tx) {
    // Not at once: the content mounts a few frames after the window opens, while the
    // window is on screen to show it arriving.
    s.arrive_in = Some(3);
    s.closing = None;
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
fn bubble_submit(s: &mut Bubble, tx: &mut Tx) {
    let text = s.input.text.trim().to_string();
    if !s.link.ask(&text) {
        return;
    }
    s.input.clear();
    dismiss(s, tx);
}

fn answer_bubble(s: &mut Bubble, choice: ConfirmOption, tx: &mut Tx) {
    s.link.answer(choice);
    dismiss(s, tx);
}

fn bubble_view(s: &Bubble, cx: &mut Cx<Bubble>) -> El {
    let p = Palette::new(cx.system_dark());
    cx.zoom(zoom());
    cx.focus_ring(2.0, 2.0, p.accent);
    // Enter presses whatever has focus, as a button on a web page does.
    cx.press_on_return();
    // No fill height: with fit_content_height, the root's own height is the window's.
    let root = col().key("bubble").w_full();
    // Folding away: the pill leaves on its exit, and the window follows once it has gone.
    if s.closing.is_some() {
        return root;
    }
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
    let mut pill = col()
        .key(format!("bubble-{}", s.summoned))
        .role("dialog")
        .label("wingsuit")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(16.0)
        .fill(t.card)
        // It arrives on the one-shot, which replays each time it is summoned under a new
        // key, and leaves on the exit. The entrance itself is nothing: there is no frame
        // on which it could be seen mounting.
        .sequence(Sequence::new(SUMMON).delay(0.06))
        .transition(pill_presence());
    if let Some(card) = &confirm {
        // The bubble is the card: it turns to the horizon and offers the answers.
        pill = pill
            .border(1.0, p.horizon)
            .child(
                row()
                    .key("bubble-head")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(brand::mark(18.0))
                    .child(
                        text(card.title.clone())
                            .key("bubble-head-text")
                            .font(TITLE)
                            .color(t.text)
                            .shrink()
                            .wrap()
                            .max_lines(2),
                    ),
            )
            .child(
                text(card.body.clone())
                    .key("bubble-body")
                    .font(LABEL)
                    .color(t.text_secondary)
                    .w_full()
                    .wrap()
                    .max_lines(1),
            )
            .child(choices::<Bubble>(card, &p, "bubble", answer_bubble, true));
        return root.child(pill);
    }
    let focused = s.input_focused;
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
        .border(
            1.0,
            if focused {
                p.accent
            } else {
                Color::TRANSPARENT
            },
        )
        .on_edit(|s: &mut Bubble| &mut s.input)
        .on_focus_change(|s: &mut Bubble, focused: bool, _tx: &mut Tx| {
            s.input_focused = focused;
        })
        .on_input_key(|s: &mut Bubble, ev: &KeyEvent, tx: &mut Tx| {
            if matches!(ev.key, rune::Key::Escape) {
                dismiss(s, tx);
                return true;
            }
            false
        })
        .on_submit(|s: &mut Bubble, tx: &mut Tx| bubble_submit(s, tx));
    pill = pill
        .child(
            row()
                .key("bubble-head")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(brand::mark(18.0))
                .child(
                    text(head_text)
                        .key("bubble-head-text")
                        .font(LABEL)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(row().key("bubble-input-row").w_full().child(input));
    root.child(pill)
}
// ------------------------------------------------------------------ scenes

/// Ready-made pictures for snapshots and tests.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Sample {
    Conversation,
    Decision,
    Empty,
    Paused,
    Offline,
    Connecting,
}

fn sample(link: &Link, which: Sample) {
    let mut shared = link.shared.lock().unwrap_or_else(|e| e.into_inner());
    *shared = Shared {
        connected: true,
        ..Shared::default()
    };
    let lines: &[(Who, &str)] = match which {
        Sample::Empty | Sample::Offline | Sample::Connecting => &[],
        _ => &[
            (Who::You, "open System Settings and go to the Display page"),
            (
                Who::Agent,
                "Opening System Settings. It took a moment because the window opened on another monitor.",
            ),
            (
                Who::Agent,
                "The Display page is open. Brightness is at 70%.",
            ),
            (
                Who::You,
                "turn the brightness down to 40% and check whether night colour is on",
            ),
        ],
    };
    for (who, text) in lines {
        shared.push(*who, (*text).to_string(), false);
    }
    shared.step = 2;
    shared.max_steps = 40;
    shared.elapsed_seconds = 6;
    match which {
        Sample::Conversation => {
            shared.state = "Acting".into();
            shared.headline = "clicking the brightness slider".into();
        }
        Sample::Paused => {
            shared.state = "Paused".into();
            shared.headline = "paused before clicking the brightness slider".into();
            shared.paused = true;
        }
        Sample::Decision => {
            shared.state = "Needs a decision".into();
            shared.headline = "Change a system setting?".into();
            shared.confirm = Some(ConfirmInfo {
                title: "Change a system setting?".into(),
                body: "Type \"40\" into the brightness field".into(),
                context: Some("turn the brightness down to 40%".into()),
                why: Some("Changes to system settings need your confirmation.".into()),
                options: vec![
                    ConfirmOption::Approve,
                    ConfirmOption::ApproveForTask,
                    ConfirmOption::Deny,
                    ConfirmOption::Stop,
                ],
            });
        }
        Sample::Empty => {}
        Sample::Offline => {
            shared.connected = false;
            shared.gave_up = true;
            shared.state = "idle".into();
        }
        Sample::Connecting => shared.connected = false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, Runtime};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Instant;

    const IDLE: &str = r#"{"event":"status","state":"idle","headline":"","step":0,"max_steps":0,"elapsed_seconds":0,"paused":false}"#;

    fn link(socket: PathBuf, shared: Shared) -> Arc<Link> {
        Arc::new(Link::new(
            socket,
            None,
            Arc::new(Mutex::new(shared)),
            Vec::new(),
        ))
    }

    fn window(link: Arc<Link>, step_aside: bool, dark: bool, size: (f32, f32)) -> Runtime<Chat> {
        let bubble = bubble_app(Arc::clone(&link), Arc::new(Inbox::default()));
        let inbox = Arc::new(Inbox::default());
        chat_app_with(link, inbox, bubble.handle(), step_aside)
            .headless_runtime(size, Env::new(dark, 1.0))
    }

    fn settle(rt: &mut Runtime<Chat>) {
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn show(rt: &mut Runtime<Chat>, which: Sample) {
        rt.update(|s, _| sample(&s.link, which));
        settle(rt);
    }

    fn inside(rect: [f32; 4], size: (f32, f32)) -> bool {
        let [x, y, w, h] = rect;
        x >= -0.5
            && y >= -0.5
            && x + w <= size.0 + 0.5
            && y + h <= size.1 + 0.5
            && w > 0.0
            && h > 0.0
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
                ("ink on your bubble", p.on_you, p.you),
                (
                    "text on a bubble that has just arrived",
                    p.t.text,
                    p.newcomer,
                ),
                ("the accent as text on bg", p.accent_ink, p.t.bg),
                ("the accent as text on a card", p.accent_ink, p.t.card),
                ("the horizon as text on bg", p.horizon, p.t.bg),
                ("the horizon as text on a card", p.horizon, p.t.card),
                ("ink on Stop", p.on_danger, p.danger),
                ("text on a note that needs attention", p.t.text, p.attention),
            ] {
                assert!(
                    contrast(fg, bg) >= 4.5,
                    "{what} (dark={dark}) is only {:.2}:1",
                    contrast(fg, bg)
                );
            }
            // Dots and the Stop fill are graphics, not text: 3:1 is the floor.
            for (what, fg, bg) in [
                ("the accent dot on bg", p.accent, p.t.bg),
                ("the horizon dot on bg", p.horizon, p.t.bg),
                ("Stop against the bg", p.danger, p.t.bg),
                ("the horizon border of a card", p.horizon, p.t.card),
            ] {
                assert!(
                    contrast(fg, bg) >= 3.0,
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

    #[test]
    fn nothing_leaves_the_window_at_its_smallest_size() {
        for dark in [true, false] {
            for which in [
                Sample::Conversation,
                Sample::Decision,
                Sample::Empty,
                Sample::Paused,
                Sample::Offline,
                Sample::Connecting,
            ] {
                let mut rt = window(
                    link(PathBuf::from("unused"), Shared::default()),
                    false,
                    dark,
                    CHAT_MIN,
                );
                show(&mut rt, which);
                for key in [
                    "rail",
                    "status",
                    "headline",
                    "pause",
                    "stop",
                    "decision",
                    "decision-approve",
                    "decision-approve-for-task",
                    "decision-deny",
                    "decision-stop",
                    "offline",
                    "composer",
                    "send",
                    "hotkey",
                    "empty",
                    "state",
                ] {
                    if let Some((rect, _)) = rt.presented(key) {
                        assert!(
                            inside(rect, CHAT_MIN),
                            "{which:?} (dark={dark}): {key} sits at {rect:?}, outside a {CHAT_MIN:?} window"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_rail_shows_the_controls_only_while_something_runs() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        show(&mut rt, Sample::Conversation);
        assert!(rt.find("pause").is_some());
        assert!(rt.find("stop").is_some());
        assert!(rt.find("typing").is_some(), "the agent is on it");
        assert!(rt.find_by_role("button", "Stop").is_ok());

        show(&mut rt, Sample::Paused);
        assert!(rt.find("pause").is_some());
        assert!(rt.find_by_role("button", "Resume").is_ok());
        assert!(rt.find("typing").is_none(), "nothing moves while paused");

        show(&mut rt, Sample::Decision);
        assert!(rt.find("decision-approve").is_some());
        assert!(rt.find("decision-deny").is_some());
        assert!(rt.find("decision-stop").is_some());
        assert!(rt.find("pause").is_none(), "the question has its own Stop");
        assert_eq!(
            rt.state.link.picture(rail_of),
            Rail::Waiting,
            "the rail agrees with the card"
        );

        show(&mut rt, Sample::Empty);
        assert!(rt.find("empty").is_some());
        assert!(rt.find("stop").is_none());
        assert!(rt.find("typing").is_none());

        show(&mut rt, Sample::Offline);
        assert!(rt.find("state").is_some());
        assert!(rt.find("send").is_some());
        assert!(rt.state.link.picture(|s| !s.connected));
    }

    #[test]
    fn approve_and_deny_weigh_the_same() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        show(&mut rt, Sample::Decision);
        let (approve, _) = rt.presented("decision-approve").unwrap();
        let (deny, _) = rt.presented("decision-deny").unwrap();
        assert_eq!(approve[2], deny[2], "the same width");
        assert_eq!(approve[3], deny[3], "the same height");
    }

    #[test]
    fn a_typed_task_reaches_the_session_and_its_question_docks() {
        let dir = std::env::temp_dir().join(format!(
            "wingsuit-chat-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("session.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (got, received) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut writer = conn.try_clone().unwrap();
            writeln!(writer, "{IDLE}").unwrap();
            let ask = r#"{"event":"status","state":"Needs a decision","headline":"Send an email?","step":2,"max_steps":40,"elapsed_seconds":3,"paused":false,"confirm":{"title":"Send an email?","body":"click Send in the mail app","context":"send an email to alex","why":"Sending cannot be taken back.","options":["approve","deny","stop"]}}"#;
            let paused = r#"{"event":"status","state":"Paused","headline":"waiting before clicking Send","step":2,"max_steps":40,"elapsed_seconds":4,"paused":true}"#;
            for line in BufReader::new(conn).lines() {
                let line = line.unwrap();
                got.send(line.clone()).unwrap();
                if line.contains("run") {
                    writeln!(writer, "{ask}").unwrap();
                } else if line.contains("confirm") {
                    writeln!(writer, "{paused}").unwrap();
                } else if line.contains("resume") {
                    return;
                }
            }
        });
        let link = link(socket, Shared::default());
        link.start();
        let mut rt = window(Arc::clone(&link), false, true, (CHAT_W, CHAT_H));
        rt.frame(0.0);
        // Deadlines are loose on purpose: these wait on real threads and a real socket, and
        // a busy machine (a build, a download) must not turn into a failure.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !link.picture(|s| s.connected) && Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            link.picture(|s| s.connected),
            "the window reached the session"
        );
        settle(&mut rt);
        assert_eq!(link.picture(|s| s.status()), "Ready");
        let first = received.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(
            first.contains("watch"),
            "the window asks to be kept up to date: {first}"
        );

        rt.click("composer");
        for ch in "mail alex the report".chars() {
            rt.key(KeyEvent::from(Key::Text(ch.to_string())));
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("send").is_some());
        rt.key(KeyEvent::from(Key::Enter));
        // A key press lands on the next frame.
        rt.frame(1.0 / 60.0);
        let run = received.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(run.contains("mail alex the report"), "{run}");
        assert!(
            rt.state.input.text.is_empty(),
            "the composer empties once the words are sent"
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while rt.find("decision-approve").is_none() && Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        settle(&mut rt);
        assert!(
            rt.find("decision").is_some(),
            "the question is waiting in the dock"
        );
        assert!(
            rt.find("decision").unwrap().1 < rt.find("composer").unwrap().1,
            "above the composer"
        );

        rt.click("decision-deny");
        let answer = received.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(answer.contains("deny"), "{answer}");

        // The session reports a pause; the rail swaps Pause for Resume, and it reaches it.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !rt.find_by_role("button", "Resume").is_ok() && Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        settle(&mut rt);
        assert!(rt.find("typing").is_none(), "nothing moves while paused");
        rt.click("pause");
        let resumed = received.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(resumed.contains("resume"), "{resumed}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no session, a press that gets through shows up as the note that it could
    /// not be sent. That is how these tests see a press.
    fn presses_that_got_through(rt: &Runtime<Chat>) -> usize {
        rt.state.link.picture(|s| {
            s.transcript
                .iter()
                .filter(|l| l.text.starts_with("That could not be sent"))
                .count()
        })
    }

    #[test]
    fn enter_and_space_press_the_control_that_has_focus() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        show(&mut rt, Sample::Decision);
        let press = |rt: &mut Runtime<Chat>, key: &str, ev: KeyEvent| {
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(1.0 / 60.0);
            rt.key(ev);
            for _ in 0..3 {
                rt.frame(1.0 / 60.0);
            }
        };
        press(&mut rt, "decision-approve", KeyEvent::from(Key::Enter));
        assert_eq!(presses_that_got_through(&rt), 1, "Enter on Approve");
        press(
            &mut rt,
            "decision-deny",
            KeyEvent::from(Key::Text(" ".into())),
        );
        assert_eq!(presses_that_got_through(&rt), 2, "Space on Deny");
        press(&mut rt, "decision-stop", KeyEvent::from(Key::Enter));
        assert_eq!(presses_that_got_through(&rt), 3, "Enter on Stop the task");
        press(
            &mut rt,
            "decision-approve-for-task",
            KeyEvent::from(Key::Enter),
        );
        assert_eq!(
            presses_that_got_through(&rt),
            4,
            "Enter on Approve for the task"
        );

        // A send that fails marks the session gone, and the rail drops its controls, so
        // each of these starts from a fresh, connected picture.
        show(&mut rt, Sample::Conversation);
        press(&mut rt, "stop", KeyEvent::from(Key::Enter));
        assert_eq!(presses_that_got_through(&rt), 1, "Enter on Stop");
        show(&mut rt, Sample::Conversation);
        press(&mut rt, "pause", KeyEvent::from(Key::Enter));
        assert_eq!(presses_that_got_through(&rt), 1, "Enter on Pause");
    }

    #[test]
    fn the_hotkey_note_leaves_on_its_own_and_takes_the_footer_with_it() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        rt.frame(0.0);
        assert!(rt.find("hotkey").is_some(), "the bind button is offered");
        rt.update(|s, _| {
            s.hotkey_bound = true;
            s.hotkey = Some("Super+Space opens the bubble anywhere".into());
            s.hotkey_until = Some(3.0);
        });
        rt.frame(1.0);
        assert!(rt.find("hotkey-status").is_some());
        for _ in 0..150 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("hotkey-status").is_none(), "the note has gone");
        assert!(
            rt.find("hotkey").is_none(),
            "and so has the offer, it is bound"
        );
    }

    #[test]
    fn new_lines_from_the_agent_are_marked_once_and_history_never_is() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        show(&mut rt, Sample::Conversation);
        assert!(
            rt.state.fresh.is_empty(),
            "a window that opens on a conversation is not saying it is all new"
        );
        rt.update(|s, _| {
            s.link
                .edit(|sh| sh.push(Who::Agent, "The page is open.".into(), false));
        });
        let id = rt.state.link.picture(|s| s.transcript.last().map(|l| l.id));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .fresh
                .iter()
                .map(|(line, _)| *line)
                .collect::<Vec<_>>(),
            vec![id.unwrap()],
            "the agent's new line is marked"
        );
        rt.update(|s, _| {
            s.link.edit(|sh| sh.push(Who::You, "thanks".into(), false));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.fresh.len(), 1, "your own line is not marked");
        for _ in 0..130 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.fresh.is_empty(), "the mark is gone after a moment");
        // A later line is marked in its turn.
        rt.update(|s, _| {
            s.link
                .edit(|sh| sh.push(Who::Agent, "And another.".into(), false));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.fresh.len(),
            1,
            "a later line is marked in its turn"
        );
    }

    #[test]
    fn the_readout_is_keyed_by_what_it_says() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        show(&mut rt, Sample::Conversation);
        assert!(rt.find("word-working-Acting").is_some());
        assert!(rt.find("dot-working-Acting").is_some());
        show(&mut rt, Sample::Paused);
        assert!(rt.find("word-working-Paused").is_some());
        assert!(rt.find("pause-word-Resume").is_some());
        assert!(
            rt.find("status").is_some(),
            "the readout itself keeps its place"
        );
    }

    #[test]
    fn the_bubble_arrives_after_its_first_frame_and_folds_away_before_it_closes() {
        let link = link(PathBuf::from("unused"), Shared::default());
        let rt_app = bubble_app(Arc::clone(&link), Arc::new(Inbox::default()));
        let mut rt = rt_app.headless_runtime((BUBBLE_W, BUBBLE_H), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(
            rt.find("bubble-input").is_some(),
            "the pill is there from the first frame, held invisible by its one-shot"
        );

        rt.update(show_bubble);
        assert_eq!(rt.state.arrive_in, Some(3), "a summons is not at once");
        let before = rt.state.summoned;
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            rt.state.summoned,
            before + 1,
            "then the content mounts afresh"
        );

        rt.update(dismiss);
        assert!(rt.state.closing.is_some(), "folding away, not gone yet");
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("bubble-input").is_none(),
            "the pill has left on its exit"
        );
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.closing.is_none(), "and then the window was closed");

        // Summoned again before a fold finishes: it stays.
        rt.update(show_bubble);
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(dismiss);
        rt.update(|s, _| s.closing = None);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("bubble-input").is_some());
    }

    #[test]
    fn reduce_motion_still_lands_the_question() {
        let mut rt = window(
            link(PathBuf::from("unused"), Shared::default()),
            false,
            true,
            (CHAT_W, CHAT_H),
        );
        rt.set_system_reduced_motion(true);
        show(&mut rt, Sample::Decision);
        let (card, _) = rt.presented("decision").unwrap();
        assert!(inside(card, (CHAT_W, CHAT_H)));
        assert!(card[3] > 150.0, "whole, not stuck part-way in: {card:?}");
    }
}
