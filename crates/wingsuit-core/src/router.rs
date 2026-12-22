//! The front desk. A small local model reads each message and decides whether it
//! is a task for the desktop agent or just conversation, which it answers
//! itself: a greeting then costs no screenshot and no cloud call. Anything the
//! model cannot make readable counts as a task, so a broken front desk never
//! swallows a request.

use std::time::Duration;

use serde::Deserialize;

use crate::action::extract_json;
use crate::provider::{ChatMessage, ChatProvider, ChatRequest, Role};

/// What the front desk made of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Task,
    /// Conversation, with the reply to show.
    Chat(String),
}

#[derive(Deserialize)]
struct Verdict {
    kind: String,
    #[serde(default)]
    reply: String,
}

/// Reads the front desk's answer.
pub fn decide(text: &str) -> Route {
    let Ok(json) = extract_json(text) else {
        return Route::Task;
    };
    let Ok(verdict) = serde_json::from_str::<Verdict>(&json) else {
        return Route::Task;
    };
    match verdict.kind.trim().to_ascii_lowercase().as_str() {
        "chat" if !verdict.reply.trim().is_empty() => Route::Chat(verdict.reply.trim().to_string()),
        _ => Route::Task,
    }
}

/// Asks the front desk about a message. None when it could not be asked.
pub async fn route(provider: &dyn ChatProvider, text: &str) -> Option<Route> {
    let request = ChatRequest {
        messages: vec![
            ChatMessage::text(Role::System, crate::prompt::ROUTER_SYSTEM),
            ChatMessage::text(Role::User, text),
        ],
        max_tokens: Some(96),
        temperature: Some(0.0),
    };
    let reply = tokio::time::timeout(Duration::from_secs(8), provider.chat(&request))
        .await
        .ok()?
        .ok()?;
    Some(decide(&reply.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_readable_chat_answer_counts_as_conversation() {
        assert_eq!(decide(r#"{"kind": "task"}"#), Route::Task);
        assert_eq!(
            decide("Sure! {\"kind\": \"chat\", \"reply\": \"Hi! What shall I do?\"} anything else"),
            Route::Chat("Hi! What shall I do?".into())
        );
        // Everything else is a task: a front desk that mumbles must not eat requests.
        assert_eq!(decide(r#"{"kind": "chat", "reply": "  "}"#), Route::Task);
        assert_eq!(decide("hello there"), Route::Task);
        assert_eq!(decide(r#"{"kind": "CHATTY"}"#), Route::Task);
        assert_eq!(decide(""), Route::Task);
    }
}
