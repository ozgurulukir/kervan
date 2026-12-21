//! SmartUI form round-trip (#159), gateway side. Port of
//! `gateways/web/src/formChannel.ts`. The renderer posts a correlated
//! submission over the socket (`action: "form"`); this validates it, forwards
//! the agent-visible prompt, and echoes two acks: "submitted" on validation and
//! a terminal ack when the daemon settles the submit.

use crate::sink::MessageSink;
use serde::Serialize;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;

/// Agent-visible prompt prefix — byte-compatible with the Node path.
pub const FORM_PROMPT_PREFIX: &str = "[smartui:form] ";
/// Forged or buggy oversized ids must not ride into ack echoes and logs.
pub const MAX_FORM_ID_CHARS: usize = 128;

/// A validated submission — exactly the keys the agent-visible prompt carries;
/// extra wire keys are dropped here.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FormSubmission {
    pub form: String,
    pub action: String,
    pub values: Value,
}

/// Whitelist-rebuild `{ form, action, values }`; `None` when malformed.
pub fn parse_form_submission(raw: &Value) -> Option<FormSubmission> {
    let object = raw.as_object()?;
    let form = object.get("form")?.as_str()?;
    let action = object.get("action")?.as_str()?;
    let values = object.get("values")?;
    if form.is_empty() || action.is_empty() || !values.is_object() {
        return None;
    }
    Some(FormSubmission {
        form: form.to_owned(),
        action: action.to_owned(),
        values: values.clone(),
    })
}

fn ack(sink: &dyn MessageSink, id: &str, ok: bool, message: &str) {
    if id.is_empty() {
        return; // uncorrelatable — nothing to fold the ack into
    }
    sink.send(&json!({"type": "formAck", "id": id, "ok": ok, "message": message}).to_string());
}

/// Handle one `form` message. Fire-and-forget: the terminal ack arrives when
/// `submit` settles, which spans a whole agent turn.
pub fn handle_form_action<F, Fut, B, E>(
    sink: Arc<dyn MessageSink>,
    msg: &Value,
    submit: F,
    begin_turn: B,
    end_turn: E,
) where
    F: FnOnce(String) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), String>> + Send + 'static,
    B: FnOnce() + Send + 'static,
    E: FnOnce() + Send + 'static,
{
    let id = msg
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.chars().count() <= MAX_FORM_ID_CHARS)
        .unwrap_or_default()
        .to_owned();
    let form = msg.get("form").and_then(parse_form_submission);
    if id.is_empty() || form.is_none() {
        ack(sink.as_ref(), &id, false, "malformed form submission");
        return;
    }
    let prompt = format!(
        "{FORM_PROMPT_PREFIX}{}",
        serde_json::to_string(&form).expect("a JSON value always serializes")
    );
    ack(sink.as_ref(), &id, true, "submitted");
    begin_turn();
    let task_sink = Arc::clone(&sink);
    let task_id = id.clone();
    tokio::spawn(async move {
        match submit(prompt).await {
            Ok(()) => ack(task_sink.as_ref(), &task_id, true, "agent turn completed"),
            Err(error) => ack(task_sink.as_ref(), &task_id, false, &error),
        }
        end_turn();
    });
}

#[cfg(test)]
#[path = "form_channel_tests.rs"]
mod tests;
