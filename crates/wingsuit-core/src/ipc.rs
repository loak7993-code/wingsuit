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
                format!(
                    "[{state}{pause}{waiting}] {headline}  step {step}/{max_steps}, {elapsed_seconds}s{looking}"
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
        };
        assert_eq!(
            waiting.describe(),
            "[Needs a decision (waiting for your answer)] Send an email?  step 3/40, 9s"
        );
    }
}
