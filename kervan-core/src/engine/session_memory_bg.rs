use std::sync::Arc;

use futures::StreamExt;

use crate::api::protocol::{ApiStreamEvent, CreateMessageRequest};
use crate::api::unified::UnifiedClient;
use crate::engine::compact::tail_chars;
use crate::engine::query_engine::{format_messages_for_summary, QueryLoopConfig};
use crate::engine::session_memory::SessionMemory;
use crate::models::message::Message;

/// Fire-and-forget: spawn a background task to update the session summary
/// every N messages. The summary is persisted to .memory.md and loaded
/// instantly on next session startup.
pub(crate) fn maybe_spawn_session_memory_update(messages: &[Message], config: &QueryLoopConfig) {
    if let Some(ref sm) = config.session_memory {
        let current_count = messages.len();
        // `should_update` is polled once per tool-loop iteration while the
        // baseline only advances after the spawned task's round trip. Without
        // the in-flight gate below, every iteration in the window would spawn
        // another task cloning the full history and issuing a billed call.
        if sm.should_update(current_count) && sm.try_begin_update() {
            let msgs_clone = messages.to_vec();
            let sm_arc = Arc::clone(sm);
            let api = Arc::clone(&config.api_client);
            let mdl = config.model.clone();
            let session_id = config.session_id.clone();
            // Same bound as the main API call (failover.rs).
            let timeout_secs = if config.api_timeout_secs > 0 {
                config.api_timeout_secs
            } else {
                crate::engine::failover::API_CALL_TIMEOUT_SECS
            };
            let existing = sm.get();
            tokio::spawn(async move {
                // Releases the in-flight slot on every exit path, including
                // panics (Drop runs while the task unwinds).
                let _guard = UpdateInFlightGuard(Arc::clone(&sm_arc));
                update_session_memory_background(
                    msgs_clone,
                    sm_arc,
                    api,
                    mdl,
                    existing,
                    session_id,
                    timeout_secs,
                )
                .await;
            });
        }
    }
}

/// Releases the session-memory in-flight slot when the spawned summariser
/// task ends.
struct UpdateInFlightGuard(Arc<SessionMemory>);

impl Drop for UpdateInFlightGuard {
    fn drop(&mut self) {
        self.0.end_update();
    }
}

/// Background task: generate a session summary and persist it.
///
/// Spawned (fire-and-forget, at most one in flight — see the in-flight gate
/// in [`maybe_spawn_session_memory_update`]) after each query loop iteration
/// when `session_memory.should_update()` returns true. Uses a lightweight
/// API call (no tools, no conversation history) to generate a rolling
/// summary that is loaded instantly on next session startup.
pub async fn update_session_memory_background(
    messages: Vec<Message>,
    session_memory: Arc<SessionMemory>,
    api_client: Arc<UnifiedClient>,
    model: String,
    existing_summary: String,
    session_id: Option<String>,
    timeout_secs: u64,
) {
    let msg_count = messages.len();
    if msg_count < 4 {
        return;
    }

    let conversation_text = format_messages_for_summary(&messages);
    let truncated = tail_chars(&conversation_text, 40_000);

    let prompt = if existing_summary.is_empty() {
        format!(
            "You are summarizing a coding assistant session. Write a rolling meeting-notes \
             summary in markdown with exactly these sections:\n\n\
             ## Task Overview\n\
             ## Current State\n\
             ## Key Discoveries\n\
             ## Next Steps\n\
             ## Context to Preserve\n\n\
             - Task Overview: what the user asked for; quote key requests verbatim.\n\
             - Current State: what is done, what is in progress, the very last action taken.\n\
             - Key Discoveries: facts learned about the codebase/environment, including \
             approaches that failed and why.\n\
             - Next Steps: concrete pending actions, in order.\n\
             - Context to Preserve: promises made to the user, constraints, stated preferences.\n\n\
             Copy exact identifiers, paths, commands and error messages verbatim — never \
             paraphrase literals. Be concise; the summary is capped at 8000 characters.\n\n\
             Conversation:\n{truncated}"
        )
    } else {
        format!(
            "You are updating a rolling summary of a coding assistant session.\n\n\
             Existing summary:\n---\n{existing_summary}\n---\n\n\
             Recent conversation:\n{truncated}\n\n\
             Rewrite the summary so it reflects the latest work. Keep the same section layout \
             (Task Overview / Current State / Key Discoveries / Next Steps / Context to \
             Preserve): merge duplicates, drop resolved items, add new discoveries and failed \
             approaches, keep the current task state accurate. Copy exact identifiers, paths, \
             commands and error messages verbatim — never paraphrase literals. Be concise; the \
             summary is capped at 8000 characters."
        )
    };

    let request = CreateMessageRequest {
        model,
        messages: vec![serde_json::json!({
            "role": "user",
            "content": prompt,
        })],
        system: Some(vec![serde_json::json!({
            "type": "text",
            "text": "You are a session summarizer. Produce concise, structured markdown summaries.",
            "cache_control": {"type": "ephemeral"},
        })]),
        tools: None,
        max_tokens: 2048,
        stream: true,
        thinking: None,
        metadata: None,
        session_id,
    };

    // Bound the whole round trip like the main API call (failover.rs): the
    // summariser runs fire-and-forget, so an unbounded stall would leak a
    // task + connection per session. Summaries are capped (max_tokens 2048),
    // so the main call timeout is generous. No client-level reqwest timeout
    // is used — a request timeout applies to the whole response body and
    // would break the long-lived main streaming calls sharing this client.
    let round_trip = async {
        let mut stream = api_client
            .create_message_stream(request)
            .await
            .map_err(|e| format!("{e}"))?;
        let mut summary_text = String::new();
        while let Some(event_result) = stream.next().await {
            match event_result {
                Ok(ApiStreamEvent::ContentBlockDelta { delta, .. }) => {
                    if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                        summary_text.push_str(text);
                    }
                }
                Err(e) => {
                    crate::log_lifecycle!(
                        warn,
                        "Session memory background update stream error: {e}"
                    );
                    return Err(format!("Stream error: {e}"));
                }
                _ => {}
            }
        }
        Ok::<String, String>(summary_text)
    };
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), round_trip).await {
        Ok(Ok(summary_text)) => {
            if !summary_text.trim().is_empty() {
                session_memory.update(summary_text).await;
                session_memory.set_message_count(msg_count);
                crate::log_lifecycle!(
                    info,
                    "Session memory updated ({} chars, at msg #{})",
                    session_memory.get().len(),
                    msg_count
                );
            }
        }
        Ok(Err(e)) => {
            crate::log_lifecycle!(warn, "Session memory background update failed: {e}");
        }
        Err(_) => {
            crate::log_lifecycle!(
                warn,
                "Session memory background update timed out after {timeout_secs}s"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::failover::API_CALL_TIMEOUT_SECS;
    use crate::models::message::{ApiUserMessage, MessageContent};

    fn test_messages(count: usize) -> Vec<Message> {
        (0..count)
            .map(|_| Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: serde_json::Value::String(format!("msg {}", uuid::Uuid::new_v4())),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            })
            .collect()
    }

    #[tokio::test]
    async fn test_background_update_returns_early_under_minimum_messages() {
        // Hermetic: exits before any API call, exercising only the guard rails.
        let dir = tempfile::tempdir().unwrap();
        let sm = Arc::new(SessionMemory::load_in(dir.path(), "bg-min"));
        assert!(sm.try_begin_update());
        update_session_memory_background(
            test_messages(3),
            Arc::clone(&sm),
            Arc::new(new_unified_client()),
            "test-model".to_string(),
            String::new(),
            None,
            API_CALL_TIMEOUT_SECS,
        )
        .await;
        assert!(
            sm.get().is_empty(),
            "no summary may be written below 4 messages"
        );
    }

    fn new_unified_client() -> UnifiedClient {
        use crate::api::protocol::ApiClientConfig;
        UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        })
    }
}
