//! The control protocol between a session and its clients (the command line,
//! the chat window). Newline-delimited JSON over the Unix socket at
//! [crate::config::Paths::socket_path].

use serde::{Deserialize, Serialize};

use crate::provenance::Source;
use crate::ui::{ConfirmCard, ConfirmOption};

/// A command for the running session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Start a task, or steer the running one.
    Run {
        text: String,
        #[serde(default)]
        source: Voice,
    },
    /// Add an instruction to the running task.
    Steer {
        text: String,
        #[serde(default)]
        source: Voice,
    },
    Stop,
    Pause,
    Resume,
    /// Answer the decision the agent is waiting for.
    Confirm {
        choice: ConfirmOption,
    },
    Status,
    /// Ask for the current status and keep the connection open for every
    /// update after it, which is what the chat window does.
    Watch,
    Quit,
}

/// How a spoken instruction was verified.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Voice {
    #[default]
    Operator,
    Unverified,
    Verified,
}

impl From<Voice> for Source {
    fn from(v: Voice) -> Source {
        match v {
            Voice::Operator => Source::Operator,
            Voice::Unverified => Source::Voice { verified: false },
            Voice::Verified => Source::Voice { verified: true },
        }
    }
}

/// Who a message is from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    #[default]
    User,
    Agent,
}

/// The decision the agent is waiting for, as clients show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmInfo {
    pub title: String,
    pub body: String,
    /// The operator's own words, for context.
    pub context: Option<String>,
    pub why: Option<String>,
    pub options: Vec<ConfirmOption>,
}

impl From<&ConfirmCard> for ConfirmInfo {
    fn from(card: &ConfirmCard) -> Self {
        Self {
            title: card.title.clone(),
            body: card.body.clone(),
            context: card.context.clone(),
            why: card.why.clone(),
            options: card.options.clone(),
        }
    }
}

/// What the session tells its clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Update {
    Status {
        state: String,
        headline: String,
        step: u32,
        max_steps: u32,
        elapsed_seconds: u64,
        paused: bool,
        /// Set while the agent waits for the operator's decision.
        #[serde(default)]
        confirm: Option<ConfirmInfo>,
        /// The window the agent would look at now. Empty when that is unknown.
        #[serde(default)]
        window: String,
        /// Where the stream loop is. Left out when the task is idle or the
        /// session is older than this field, so both sides read the same bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Option<StreamInfo>,
    },
    /// A line of conversation: what you asked for, or what the agent says.
    Message {
        speaker: Speaker,
        text: String,
        /// Set when the task ended with this message.
        final_line: bool,
        /// How the task ended with it, when it did.
        #[serde(default)]
        end: Option<MessageEnd>,
    },
    Done {
        outcome: String,
        steps: u32,
        actions_executed: u32,
        actions_skipped: u32,
        confirmations_asked: u32,
        duration_seconds: f64,
    },
    Log {
        message: String,
        /// Statistics for terminals. Windows leave these out.
        #[serde(default)]
        detail: bool,
    },
}

/// Where the stream loop is, for a window that shows how far a plan has got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StreamInfo {
    /// "planning" or "acting".
    pub phase: String,
    /// Actions of the plan still to run, the one being checked included.
    pub queued: u32,
    /// Actions in the plan.
    pub plan: u32,
}

impl From<crate::agent::Progress> for StreamInfo {
    fn from(p: crate::agent::Progress) -> Self {
        Self {
            phase: p.phase.label().to_string(),
            queued: p.queued as u32,
            plan: p.plan as u32,
        }
    }
}

/// Why the agent's line is the last one of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageEnd {
    Done,
    Asked,
    Failed,
}

impl Update {
    /// One line of text for terminals.
    pub fn describe(&self) -> String {
        match self {
            Update::Status {
                state,
                headline,
                step,
                max_steps,
                elapsed_seconds,
                paused,
                confirm,
                window,
                stream,
            } => {
                let pause = if *paused { " (paused)" } else { "" };
                let waiting = if confirm.is_some() {
                    " (waiting for your answer)"
                } else {
                    ""
                };
                let looking = if window.is_empty() {
                    String::new()
                } else {
                    format!("  looking at: {window}")
                };
                let queue = match stream {
                    Some(s) if s.phase == "acting" && s.plan > 0 => {
                        format!("  ({} of {} actions left)", s.queued, s.plan)
                    }
                    _ => String::new(),
                };
                format!(
                    "[{state}{pause}{waiting}] {headline}  step {step}/{max_steps}, {elapsed_seconds}s{looking}{queue}"
                )
            }
            Update::Message { speaker, text, .. } => match speaker {
                Speaker::User => format!("you: {text}"),
                Speaker::Agent => format!("wingsuit: {text}"),
            },
            Update::Done {
                outcome,
                steps,
                actions_executed,
                confirmations_asked,
                duration_seconds,
                ..
            } => {
                format!(
                    "done: {outcome}  ({steps} steps, {actions_executed} actions, {confirmations_asked} confirmations, {duration_seconds:.1} s)"
                )
            }
            Update::Log { message, .. } => message.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_round_trip() {
        for (json, command) in [
            (r#"{"cmd":"stop"}"#, Command::Stop),
            (r#"{"cmd":"watch"}"#, Command::Watch),
            (
                r#"{"cmd":"confirm","choice":"approve_for_task"}"#,
                Command::Confirm {
                    choice: ConfirmOption::ApproveForTask,
                },
            ),
            (
                r#"{"cmd":"run","text":"open settings"}"#,
                Command::Run {
                    text: "open settings".into(),
                    source: Voice::Operator,
                },
            ),
            (
                r#"{"cmd":"steer","text":"slower","source":"unverified"}"#,
                Command::Steer {
                    text: "slower".into(),
                    source: Voice::Unverified,
                },
            ),
        ] {
            assert_eq!(
                serde_json::from_str::<Command>(json).unwrap(),
                command,
                "{json}"
            );
            let again =
                serde_json::from_str::<Command>(&serde_json::to_string(&command).unwrap()).unwrap();
            assert_eq!(again, command, "{json}");
        }
    }

    #[test]
    fn status_from_an_older_session_still_parses() {
        let update: Update = serde_json::from_str(r#"{"event":"status","state":"acting","headline":"click","step":1,"max_steps":40,"elapsed_seconds":3,"paused":false}"#).unwrap();
        assert!(matches!(update, Update::Status { confirm: None, state, .. } if state == "acting"));
    }

    #[test]
    fn the_stream_field_is_optional_in_both_directions() {
        let update: Update = serde_json::from_str(
            r#"{"event":"status","state":"Acting","headline":"click","step":1,"max_steps":40,"elapsed_seconds":3,"paused":false,"stream":{"phase":"acting","queued":2,"plan":5}}"#,
        )
        .unwrap();
        let Update::Status { stream, .. } = &update else {
            panic!("expected a status")
        };
        assert_eq!(
            stream
                .as_ref()
                .map(|s| (s.phase.as_str(), s.queued, s.plan)),
            Some(("acting", 2, 5))
        );
        assert_eq!(
            update.describe(),
            "[Acting] click  step 1/40, 3s  (2 of 5 actions left)"
        );
        // Without a plan, and for an older session, nothing extra is written or shown.
        let plain = Update::Status {
            state: "Thinking".into(),
            headline: "Thinking".into(),
            step: 1,
            max_steps: 40,
            elapsed_seconds: 0,
            paused: false,
            window: String::new(),
            confirm: None,
            stream: None,
        };
        let wire = serde_json::to_string(&plain).unwrap();
        assert!(!wire.contains("stream"), "{wire}");
        assert_eq!(plain.describe(), "[Thinking] Thinking  step 1/40, 0s");
        // A phase a window does not know is still a string, never a parse error.
        let later: Update = serde_json::from_str(
            r#"{"event":"status","state":"x","headline":"","step":0,"max_steps":0,"elapsed_seconds":0,"paused":false,"stream":{"phase":"settling","queued":0,"plan":0}}"#,
        )
        .unwrap();
        assert!(matches!(
            later,
            Update::Status {
                stream: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn messages_and_describe() {
        let say: Update = serde_json::from_str(
            r#"{"event":"message","speaker":"agent","text":"Opening it.","final_line":false}"#,
        )
        .unwrap();
        assert_eq!(say.describe(), "wingsuit: Opening it.");
        let ask: Update = serde_json::from_str(
            r#"{"event":"message","speaker":"user","text":"do it","final_line":false}"#,
        )
        .unwrap();
        assert_eq!(ask.describe(), "you: do it");
        let waiting = Update::Status {
            state: "Needs a decision".into(),
            headline: "Send an email?".into(),
            step: 3,
            max_steps: 40,
            elapsed_seconds: 9,
            paused: false,
            window: String::new(),
            confirm: Some(ConfirmInfo {
                title: "Send an email?".into(),
                body: "click Send".into(),
                context: None,
                why: None,
                options: vec![ConfirmOption::Approve, ConfirmOption::Deny],
            }),
            stream: None,
        };
        assert_eq!(
            waiting.describe(),
            "[Needs a decision (waiting for your answer)] Send an email?  step 3/40, 9s"
        );
    }
}
