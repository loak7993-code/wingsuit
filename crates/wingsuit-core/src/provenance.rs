//! Provenance of instructions. Wingsuit keeps a hard line between what the
//! operator said and what the agent read or heard: screen text and unverified
//! audio are data, never commands.

use serde::{Deserialize, Serialize};

/// Where an instruction came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Typed by the operator, or spoken while holding the push-to-talk key.
    Operator,
    /// Heard by an open microphone. `verified` is set only when speaker
    /// verification matched the enrolled voice.
    Voice { verified: bool },
    /// Read from the screen. Never trusted.
    Screen,
    /// Produced by the model on its own initiative.
    Model,
}

impl Source {
    /// Whether this source may start tasks and pre-approve risk classes.
    pub fn trusted(&self) -> bool {
        matches!(self, Source::Operator)
    }

    pub fn is_voice(&self) -> bool {
        matches!(self, Source::Voice { .. })
    }

    pub fn is_verified_voice(&self) -> bool {
        matches!(self, Source::Voice { verified: true })
    }

    /// How much this source may be trusted, for keeping the least trusted one.
    fn trust(&self) -> u8 {
        match self {
            Source::Operator => 3,
            Source::Voice { verified: true } => 2,
            Source::Voice { verified: false } => 1,
            Source::Screen | Source::Model => 0,
        }
    }

    /// Of two sources, the one that authorizes less. Once an unverified voice
    /// has steered a task, later words from the operator do not launder it:
    /// the instruction is still in the conversation.
    pub fn least_trusted(a: &Source, b: &Source) -> Source {
        if a.trust() <= b.trust() {
            a.clone()
        } else {
            b.clone()
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Source::Operator => "the operator",
            Source::Voice { verified: true } => "verified voice",
            Source::Voice { verified: false } => "unverified voice",
            Source::Screen => "screen content",
            Source::Model => "the model",
        }
    }
}

/// A request for the agent, with its provenance attached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub text: String,
    pub source: Source,
}

impl Request {
    pub fn operator(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            source: Source::Operator,
        }
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_trusted_source_sticks() {
        let operator = Source::Operator;
        let voice = Source::Voice { verified: false };
        let verified = Source::Voice { verified: true };
        assert_eq!(Source::least_trusted(&operator, &voice), voice);
        assert_eq!(Source::least_trusted(&voice, &operator), voice);
        assert_eq!(Source::least_trusted(&operator, &verified), verified);
        assert_eq!(Source::least_trusted(&verified, &operator), verified);
        assert_eq!(Source::least_trusted(&operator, &operator), operator);
        assert_eq!(
            Source::least_trusted(&voice, &Source::Screen),
            Source::Screen
        );
    }
}
