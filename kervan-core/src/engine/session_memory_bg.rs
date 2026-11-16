use std::sync::Arc;

use crate::api::client::{ApiStreamEvent, CreateMessageRequest};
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
        if sm.should_update(current_count) {
            let msgs_clone = messages.to_vec();
            let sm_arc = Arc::clone(sm);
            let api = Arc::clone(&config.api_client);
            let mdl = config.model.clone();
            let session_id = config.session_id.clone();
            let existing = sm.get();
            tokio::spawn(async move {
                update_session_memory_background(
                    msgs_clone, sm_arc, api, mdl, existing, session_id,
                )
                .await;
            });
        }
    }
}

/// Background task: generate a session summary and persist it.
///
/// Spawned (fire-and-forget) after each query loop iteration when
/// `session_memory.should_update()` returns true. Uses a lightweight
/// API call (no tools, no conversation history) to generate a rolling
/// summary that is loaded instantly on next session startup.
pub async fn update_session_memory_background(
    messages: Vec<Message>,
    session_memory: Arc<SessionMemory>,
    api_client: Arc<UnifiedClient>,
    model: String,
    existing_summary: String,
    session_id: Option<String>,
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

    match api_client.create_message_stream(request).await {
        Ok(mut stream) => {
            use futures::StreamExt;
            let mut summary_text = String::new();
            while let Some(event_result) = stream.next().await {
                match event_result {
                    Ok(ApiStreamEvent::ContentBlockDelta { delta, .. }) => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            summary_text.push_str(text);
                        }
                    }
                    Err(e) => {
                        eprintln!("Session memory background update stream error: {e}");
                        break;
                    }
                    _ => {}
                }
            }
            if !summary_text.trim().is_empty() {
                session_memory.update(summary_text);
                session_memory.set_message_count(msg_count);
                eprintln!(
                    "Session memory updated ({} chars, at msg #{})",
                    session_memory.get().len(),
                    msg_count
                );
            }
        }
        Err(e) => {
            eprintln!("Session memory background update failed: {e}");
        }
    }
}
