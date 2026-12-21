//! Pre-LLM slash-command interception for the web gateway.
//!
//! Ported from `gateways/web/src/commands.ts`. A slash prompt is parsed,
//! checked against the canonical registry, dispatched through the command
//! bridge seam, and streamed back as `assistant_chunk` + `result` +
//! `submitDone` frames. Unknown commands get an explicit notice and are never
//! forwarded to the model. `/quit` closes the socket with the code/reason pair
//! the browser classifies as terminal (#783).
//!
//! The dispatch, frame sink and close hook are injected so the gate is testable
//! without a daemon, a WebSocket or a state root. No lock guard or mutable
//! borrow is held across the dispatch await: the bridge receives an owned
//! snapshot and returns its navigation change as data.

use super::registry::{is_registered_command, parse_command};
use super::session::{GatewaySessionState, SessionView, StateUpdate};
use crate::ws_frames::{to_string, DataFrame};
use crate::ws_reject::{CLOSE_QUIT, QUIT_REASON};
use std::future::Future;

/// Owned inputs handed to the command bridge seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchInput {
    pub command: String,
    pub args: String,
    pub session_id: String,
    pub session: SessionView,
    pub is_private_chat: bool,
}

/// The bridge's reply plus any navigation transition to apply afterwards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispatchOutcome {
    pub reply: Option<String>,
    pub update: Option<StateUpdate>,
}

/// One interception: prompt, connection identity and navigation state.
pub struct SlashContext<'a> {
    pub prompt: &'a str,
    pub session_id: &'a str,
    pub session_state: &'a mut GatewaySessionState,
    /// A token-authenticated web session has DM standing, so privileged
    /// commands are allowed (#672).
    pub is_private_chat: bool,
}

/// True when the trimmed text begins with `/`.
pub fn is_slash_command(text: &str) -> bool {
    text.trim().starts_with('/')
}

/// Handle a slash command before the LLM. Returns `true` when the message was
/// consumed as a slash command, `false` for ordinary prompts.
pub async fn handle_slash_command<D, Fut, S, C>(
    ctx: SlashContext<'_>,
    dispatch: D,
    send: S,
    close: C,
) -> bool
where
    D: FnOnce(DispatchInput) -> Fut,
    Fut: Future<Output = Result<DispatchOutcome, String>>,
    S: Fn(&str),
    C: Fn(u16, &str),
{
    let trimmed = ctx.prompt.trim();
    if !trimmed.starts_with('/') {
        return false;
    }

    let parsed = parse_command(trimmed);
    let command = parsed
        .as_ref()
        .map_or_else(|| first_token(trimmed), |value| value.command.clone());
    let args = parsed.as_ref().map_or("", |value| value.args.as_str());
    let is_quit = command == "/quit";

    let (reply, success) = if parsed
        .as_ref()
        .is_some_and(|value| is_registered_command(&value.command))
    {
        let input = DispatchInput {
            command: command.clone(),
            args: args.to_owned(),
            session_id: ctx.session_id.to_owned(),
            session: ctx.session_state.view(),
            is_private_chat: ctx.is_private_chat,
        };
        match dispatch(input).await {
            Ok(outcome) => {
                if let Some(update) = outcome.update {
                    ctx.session_state.apply(update);
                }
                let text = outcome
                    .reply
                    .unwrap_or_else(|| format!("Command `{command}` completed with no output."));
                (text, true)
            }
            Err(error) => (format!("❌ **Command error:** {error}"), false),
        }
    } else {
        (
            format!(
                "❌ **Unknown command:** `{command}`\n\nType `/help` to view all available commands."
            ),
            false,
        )
    };

    send(&to_string(&DataFrame::new(
        "stream",
        serde_json::json!({ "type": "assistant_chunk", "content": reply }),
    )));
    send(&to_string(&DataFrame::new(
        "stream",
        serde_json::json!({ "type": "result", "total_tokens": 0, "total_cost_usd": 0 }),
    )));
    send(&to_string(&DataFrame::new(
        "submitDone",
        serde_json::json!({ "success": success }),
    )));

    if is_quit {
        close(CLOSE_QUIT, QUIT_REASON);
    }
    true
}

fn first_token(text: &str) -> String {
    text.split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
