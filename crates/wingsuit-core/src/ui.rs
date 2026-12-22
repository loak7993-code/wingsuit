//! What the overlay shows. This is plain data so the agent loop can be tested
//! without a display; the overlay crate turns it into pixels.

use serde::{Deserialize, Serialize};

use crate::action::{Risk, Shape};
use crate::frame::Rect;

/// Coarse state of the agent, shown as text so it never relies on colour alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Acting,
    Paused,
    Decision,
    Done,
    Error,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Idle => "Idle",
            State::Listening => "Listening",
            State::Thinking => "Thinking",
            State::Acting => "Acting",
            State::Paused => "Paused",
            State::Decision => "Needs a decision",
            State::Done => "Done",
            State::Error => "Stopped",
        }
    }

    /// Whether the status bar should be on screen at all.
    pub fn is_visible(self) -> bool {
        !matches!(self, State::Idle)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub shape: Shape,
    pub rect: Rect,
    pub label: Option<String>,
}

/// A choice the overlay can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmOption {
    Approve,
    Deny,
    /// Stop asking for this risk class during this task.
    ApproveForTask,
    /// Add half of the original budget again.
    Extend,
    Stop,
}

impl ConfirmOption {
    pub fn label(self) -> &'static str {
        match self {
            ConfirmOption::Approve => "Approve",
            ConfirmOption::Deny => "Deny",
            ConfirmOption::ApproveForTask => "Approve this kind for the task",
            ConfirmOption::Extend => "Extend the budget",
            ConfirmOption::Stop => "Stop the task",
        }
    }

    /// Physical key (US layout) that also triggers it, for keyboard users.
    pub fn key(self) -> Option<&'static str> {
        match self {
            ConfirmOption::Approve => Some("y"),
            ConfirmOption::Deny => Some("n"),
            ConfirmOption::ApproveForTask => Some("t"),
            ConfirmOption::Extend => Some("e"),
            ConfirmOption::Stop => Some("esc"),
        }
    }
}

/// Why a card is being shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    /// The agent needs permission for a risky action.
    Decision,
    /// Housekeeping: budgets, questions, step review.
    Notice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmCard {
    pub title: String,
    pub body: String,
    /// The operator's own words, for context.
    pub context: Option<String>,
    pub why: Option<String>,
    pub options: Vec<ConfirmOption>,
    pub tone: Tone,
}

impl ConfirmCard {
    pub fn for_risk(
        risk: Risk,
        action: &crate::action::Action,
        request: &str,
        why: &str,
        allow_remember: bool,
    ) -> Self {
        let mut options = vec![ConfirmOption::Approve, ConfirmOption::Deny];
        if allow_remember {
            options.push(ConfirmOption::ApproveForTask);
        }
        options.push(ConfirmOption::Stop);
        Self {
            title: risk.title().to_string(),
            body: format!("Action: {}", action.describe()),
            context: Some(ellipsize(request, 160)),
            why: Some(format!("{} {}", risk.explanation(), why.trim())),
            options,
            tone: Tone::Decision,
        }
    }

    pub fn step_review(step: &crate::action::Step) -> Self {
        let body = step
            .actions
            .iter()
            .map(|a| a.describe())
            .collect::<Vec<_>>()
            .join("; ");
        Self {
            title: "Go ahead?".into(),
            body: ellipsize(&body, 300),
            context: step.thought.clone(),
            why: Some("Step mode asks before every step.".into()),
            options: vec![
                ConfirmOption::Approve,
                ConfirmOption::ApproveForTask,
                ConfirmOption::Deny,
                ConfirmOption::Stop,
            ],
            tone: Tone::Notice,
        }
    }

    pub fn budget(exhausted: &crate::budget::Exhausted, used: &str) -> Self {
        Self {
            title: "Budget reached".into(),
            body: format!("{exhausted}. Used so far: {used}."),
            context: None,
            why: Some("Nothing more happens until you decide.".into()),
            options: vec![ConfirmOption::Extend, ConfirmOption::Stop],
            tone: Tone::Notice,
        }
    }

    pub fn question(text: &str) -> Self {
        Self {
            title: "The agent has a question".into(),
            body: text.to_string(),
            context: None,
            why: None,
            options: vec![ConfirmOption::Stop],
            tone: Tone::Notice,
        }
    }
}

/// How far the task has got. Backend only: the overlay never draws it, so the
/// operator reads what the agent is doing rather than a counter. Terminals,
/// the control socket and the audit trail read it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meter {
    pub step: u32,
    pub max_steps: u32,
    pub elapsed_seconds: u64,
    pub tokens: u64,
    pub cost: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayView {
    pub state: State,
    pub headline: String,
    pub detail: Option<String>,
    /// The agent's latest message, drawn as a chat bubble under the status bar.
    pub bubble: Option<String>,
    pub annotations: Vec<Annotation>,
    pub confirm: Option<ConfirmCard>,
    pub meter: Meter,
    /// The focused app. Backend only: `wingsuit status` prints it and the
    /// overlay does not, so nothing technical sits next to what the agent says.
    pub target: Option<String>,
}

impl OverlayView {
    pub fn idle() -> Self {
        Self {
            state: State::Idle,
            headline: String::new(),
            detail: None,
            bubble: None,
            annotations: Vec::new(),
            confirm: None,
            meter: Meter::default(),
            target: None,
        }
    }

    pub fn status(state: State, headline: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            state,
            headline: headline.into(),
            detail,
            bubble: None,
            annotations: Vec::new(),
            confirm: None,
            meter: Meter::default(),
            target: None,
        }
    }
}

fn ellipsize(text: &str, max_chars: usize) -> String {
    let mut s: String = text.trim().chars().take(max_chars).collect();
    if text.trim().chars().count() > max_chars {
        s.push_str("...");
    }
    s
}

/// Colours taken from the desktop's own theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub dark: bool,
    /// Window background, as in the theme's "Window" or "View" set.
    pub window: [u8; 3],
    pub text: [u8; 3],
    /// Secondary text from the theme.
    pub muted: [u8; 3],
    /// The theme's selection or accent colour.
    pub accent: [u8; 3],
    /// Text the theme places on its accent.
    pub on_accent: [u8; 3],
    pub border: [u8; 3],
}

/// Rune's blue, as the accent of the midnight palette.
pub const BLUE: [u8; 3] = [67, 146, 247];

impl Palette {
    /// Rune's dark theme: a near-black navy, light grey text, one blue accent.
    pub const fn midnight() -> Self {
        Palette {
            dark: true,
            window: [18, 19, 20],
            text: [239, 240, 242],
            muted: [162, 165, 170],
            accent: BLUE,
            on_accent: [17, 17, 27],
            border: [58, 60, 66],
        }
    }
}

impl Default for Palette {
    /// Midnight is the default on every desktop.
    fn default() -> Self {
        Palette::midnight()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// Midnight: the same dark, blue palette on every desktop.
    #[default]
    Dark,
    /// Follow the desktop's light or dark scheme.
    Auto,
    Light,
}

/// Where the overlay's one accent colour comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccentChoice {
    /// Rune's blue, the same on every desktop.
    #[default]
    Blue,
    /// The desktop theme's own accent.
    Auto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayPrefs {
    pub theme: ThemeChoice,
    pub accent: AccentChoice,
    /// Surface opacity, 0.5 to 1.0. Raised automatically when text contrast needs it.
    pub opacity: f32,
    /// Font family. Empty picks the first of Noto Sans, DejaVu Sans or whatever is installed.
    pub font: String,
    pub font_size: f32,
}

impl Default for OverlayPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            accent: AccentChoice::Blue,
            opacity: 0.92,
            font: String::new(),
            font_size: 18.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_offer_the_right_options() {
        let card = ConfirmCard::for_risk(
            Risk::Send,
            &crate::action::Action::click(1, 2),
            "send the report",
            "gated as confirm",
            true,
        );
        assert_eq!(
            card.options,
            vec![
                ConfirmOption::Approve,
                ConfirmOption::Deny,
                ConfirmOption::ApproveForTask,
                ConfirmOption::Stop
            ]
        );
        assert_eq!(card.tone, Tone::Decision);
        assert!(card.title.contains("send"));
        let card = ConfirmCard::for_risk(
            Risk::Send,
            &crate::action::Action::click(1, 2),
            "x",
            "y",
            false,
        );
        assert!(!card.options.contains(&ConfirmOption::ApproveForTask));
        assert_eq!(ConfirmOption::Deny.key(), Some("n"));
    }

    #[test]
    fn ellipsis_keeps_short_text() {
        assert_eq!(ellipsize("short", 10), "short");
        assert_eq!(ellipsize("a very long piece of text", 6), "a very...");
        assert!(!State::Idle.is_visible());
        assert!(State::Decision.is_visible());
    }
}
