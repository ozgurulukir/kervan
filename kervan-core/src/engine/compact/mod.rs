mod micro;
pub mod pre_query;
mod split;
pub mod strategies;

use futures::StreamExt;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

pub use crate::engine::transcript_persist::session_memory_compact_and_persist;
pub use micro::{micro_compact, MicroCompactStats, MICRO_COMPACT_EXEMPT_TOOLS};
pub use split::{
    adjust_compact_split, exceeds_compact_threshold, token_aware_compact_split,
    DEFAULT_COMPACT_THRESHOLD_TOKENS, DEFAULT_KEEP_RECENT,
};
pub use strategies::{
    adaptive_keep_recent, reactive_compact, record_compact_feedback, session_memory_compact,
    session_memory_compact_with_budget, tail_chars,
};
pub use strategies::{ADAPTIVE_KEEP_RECENT_MAX, ADAPTIVE_KEEP_RECENT_MIN};

use crate::api::protocol::{ApiStreamEvent, CreateMessageRequest};
use crate::engine::api_builder::build_api_request;
use crate::engine::query_engine::{
    estimate_tokens, format_messages_for_summary, EngineError, EngineEvent, QueryLoopConfig,
};
use crate::models::message::{Message, MessageContent};

/// Compact messages in-place: summarize old messages via API and replace with a boundary.
///
/// Uses the shared token-aware split boundary and only succeeds when the
/// estimated token count strictly drops; otherwise history is left untouched
/// and `compact_no_progress` is returned. `over_budget` must come from the
/// caller's budget signal (TokenCounter status or a provider context-overflow
/// error) rather than a fresh chars/4 estimate, which undercounts CJK history
/// and calibrated baselines.
pub async fn compact_messages(
    messages: &mut Vec<Message>,
    tx: mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
    keep_recent: usize,
    over_budget: bool,
) -> Result<(), EngineError> {
    let tokens_before = estimate_tokens(messages);
    let old_count = token_aware_compact_split(messages, keep_recent, over_budget);
    if old_count == 0 || old_count >= messages.len() {
        return Err(EngineError {
            code: "compact_no_progress".to_string(),
            message: "Compaction made no progress: no old messages to summarize".to_string(),
            details: None,
        });
    }
    let old_messages: Vec<Message> = messages[..old_count].to_vec();
    let recent_messages: Vec<Message> = messages[old_count..].to_vec();

    let raw_summary = format_messages_for_summary(&old_messages);
    let max_summary_chars: usize = 60_000;
    let truncated_summary = if raw_summary.len() > max_summary_chars {
        format!(
            "{}...\n\n[Conversation truncated, {} total chars]",
            raw_summary
                .chars()
                .take(max_summary_chars)
                .collect::<String>(),
            raw_summary.len()
        )
    } else {
        raw_summary
    };
    let summary_instruction = format!(
        "Summarize concisely, preserving key context, decisions, file changes, \
         and unfinished work or commitments to the user:\n\n{}",
        truncated_summary
    );

    let main_request = build_api_request(messages, config);
    let old_api_messages: Vec<serde_json::Value> = old_messages
        .iter()
        .filter_map(|msg| match &msg.content {
            MessageContent::User { message, .. } => Some(serde_json::json!({
                "role": message.role,
                "content": message.content,
            })),
            MessageContent::Assistant { message, .. } => {
                let content_value =
                    serde_json::to_value(&message.content).unwrap_or(Value::Array(vec![]));
                Some(serde_json::json!({
                    "role": message.role,
                    "content": content_value,
                }))
            }
            _ => None,
        })
        .collect();
    let request = CreateMessageRequest::for_cache_safe_compaction(
        &main_request,
        &old_api_messages,
        &summary_instruction,
    );

    // Same bound as the main API call (failover.rs). The abort select! below
    // only fires once stream events arrive, so a provider that accepts the
    // connection and stalls would otherwise wedge the whole turn (compaction
    // runs inline on the hot path) with Ctrl+C ignored. The bound covers the
    // entire round trip: summaries are capped (max_tokens 4096), so the main
    // call timeout is generous. No client-level reqwest timeout is used — a
    // request timeout applies to the whole response body and would break the
    // long-lived main streaming calls sharing this client.
    let timeout_secs = if config.api_timeout_secs > 0 {
        config.api_timeout_secs
    } else {
        crate::engine::failover::API_CALL_TIMEOUT_SECS
    };
    let summary_round_trip = async {
        let stream_result = config.api_client.create_message_stream(request).await;
        let mut stream = match stream_result {
            Ok(s) => s,
            Err(e) => {
                return Err(EngineError {
                    code: "compact_failed".to_string(),
                    message: format!("Failed to call summary API: {}", e),
                    details: None,
                });
            }
        };

        let mut summary_text = String::new();
        loop {
            let event_result = tokio::select! {
                r = stream.next() => r,
                _ = crate::engine::wait_for_abort(config.abort_rx.clone()) => {
                    crate::log_lifecycle!(info, "Compact aborted by user");
                    return Err(EngineError {
                        code: "compact_aborted".to_string(),
                        message: "User aborted compaction".to_string(),
                        details: None,
                    });
                }
            };
            let Some(event_result) = event_result else {
                break;
            };
            match event_result {
                Ok(event) => {
                    if let ApiStreamEvent::ContentBlockDelta { delta, .. } = event {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            summary_text.push_str(text);
                        }
                    }
                }
                Err(e) => {
                    crate::log_lifecycle!(warn, "Compact: stream error: {}", e);
                    break;
                }
            }
        }
        Ok(summary_text)
    };
    let mut summary_text = match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        summary_round_trip,
    )
    .await
    {
        Ok(Ok(text)) => text,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(EngineError {
                code: "compact_failed".to_string(),
                message: format!("Summary API call timed out after {}s", timeout_secs),
                details: None,
            });
        }
    };

    if summary_text.trim().is_empty() {
        summary_text = format!(
            "[Previous conversation ({} messages) was compacted]",
            old_count
        );
    }

    let boundary = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::System {
            subtype: crate::models::message::SystemSubtype::CompactBoundary,
            content: summary_text,
        },
    };

    let mut candidate = Vec::with_capacity(recent_messages.len() + 1);
    candidate.push(boundary);
    candidate.extend(recent_messages);

    let tokens_after = estimate_tokens(&candidate);
    if tokens_after >= tokens_before {
        return Err(EngineError {
            code: "compact_no_progress".to_string(),
            message: format!(
                "Compaction made no progress: estimated tokens did not drop ({} -> {})",
                tokens_before, tokens_after
            ),
            details: None,
        });
    }
    *messages = candidate;
    crate::engine::transcript_persist::persist_compacted_transcript(
        config.session_id.as_deref(),
        config.sessions_dir.as_deref(),
        messages,
    )
    .await;

    let _ = tx.send(EngineEvent::Progress {
        tool_use_id: String::new(),
        data: serde_json::json!({"message": format!("Context compacted: {} messages summarized ({} -> {} est. tokens)", old_count, tokens_before, tokens_after)}),
    }).await;

    Ok(())
}

/// Compact on context window overflow and retry the query.
pub async fn context_overflow_compact(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
) {
    crate::log_lifecycle!(info, "Context window exceeded, auto-compacting...");
    let _ = tx
        .send(EngineEvent::AssistantChunk {
            content: "🗜️ Context window full — auto-compacting conversation history...\n"
                .to_string(),
            tool_use_id: None,
        })
        .await;

    if let Some(last) = messages.last() {
        if matches!(&last.content, MessageContent::Assistant { .. }) {
            messages.pop();
        }
    }
    let user_msg = messages.pop();

    let keep_recent: usize =
        adaptive_keep_recent(&config.adaptive_compact).min(messages.len().saturating_sub(2).max(1));
    let tokens_before = estimate_tokens(messages);
    let split = token_aware_compact_split(messages, keep_recent, true);
    let mut compacted = false;
    if split > 0 && split < messages.len() {
        let old_messages = &messages[..split];
        let summary_prompt = format!(
            "Summarize the following conversation history concisely, \
             preserving key context, decisions, and file changes:\n\n{}",
            format_messages_for_summary(old_messages)
        );
        let summary_request = CreateMessageRequest {
            model: config.model.clone(),
            messages: vec![serde_json::json!({
                "role": "user",
                "content": summary_prompt,
            })],
            system: Some(vec![serde_json::json!({
                "type": "text",
                "text": "You are a conversation summariser. Produce a concise summary.",
            })]),
            tools: None,
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: config.session_id.clone(),
        };
        let compact_abort_rx = config.abort_rx.clone();
        let compact_api_client = Arc::clone(&config.api_client);
        // Bound the summarisation round trip like the main call (failover.rs):
        // a provider that accepts the connection and stalls would otherwise
        // hang the retry forever. On timeout the existing error arm falls back
        // to truncating instead of compacting.
        let timeout_secs = if config.api_timeout_secs > 0 {
            config.api_timeout_secs
        } else {
            crate::engine::failover::API_CALL_TIMEOUT_SECS
        };
        let summary_result =
            match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), async move {
                let mut stream = compact_api_client
                    .create_message_stream(summary_request)
                    .await
                    .map_err(|e| format!("{}", e))?;
                let mut text = String::new();
                let abort_rx = compact_abort_rx;
                loop {
                    let event_result = tokio::select! {
                        r = stream.next() => r,
                        _ = crate::engine::wait_for_abort(abort_rx.clone()) => {
                            crate::log_lifecycle!(info, "Aborted during compact summary streaming");
                            break;
                        }
                    };
                    let Some(event_result) = event_result else {
                        break;
                    };
                    match event_result {
                        Ok(ApiStreamEvent::ContentBlockDelta { delta, .. }) => {
                            if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                text.push_str(t);
                            }
                        }
                        Ok(ApiStreamEvent::MessageStop) => break,
                        Ok(ApiStreamEvent::Error { error }) => {
                            return Err(format!("{}: {}", error.error_type, error.message));
                        }
                        Err(e) => return Err(format!("{}", e)),
                        _ => {}
                    }
                }
                Ok::<String, String>(text)
            })
            .await
            {
                Ok(inner) => inner,
                Err(_) => Err(format!(
                    "Compact summary call timed out after {}s",
                    timeout_secs
                )),
            };

        let candidate = match summary_result {
            Ok(summary_text) if !summary_text.is_empty() => {
                let mut next = vec![Message {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    content: MessageContent::System {
                        subtype: crate::models::message::SystemSubtype::CompactBoundary,
                        content: summary_text,
                    },
                }];
                next.extend(messages[split..].iter().cloned());
                Some(next)
            }
            Ok(_) | Err(_) => {
                // Summary generation failed. The dropped prefix must leave an
                // in-band marker so the model is not handed a history that
                // begins mid-exchange with no signal (issue #560).
                let dropped_count = split;
                crate::log_lifecycle!(
                    warn,
                    "Auto-compact summary failed, dropping {} messages with a boundary marker",
                    dropped_count
                );
                let mut next = vec![Message {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    content: MessageContent::System {
                        subtype: crate::models::message::SystemSubtype::CompactBoundary,
                        content: format!(
                            "[Conversation compacted: summary generation failed, {} earlier messages were dropped]",
                            dropped_count
                        ),
                    },
                }];
                next.extend(messages[split..].iter().cloned());
                if next.len() > 10 {
                    reactive_compact(&mut next, None);
                }
                Some(next)
            }
        };

        if let Some(next) = candidate {
            let tokens_after = estimate_tokens(&next);
            if tokens_after < tokens_before {
                *messages = next;
                compacted = true;
                crate::log_lifecycle!(
                    info,
                    "Auto-compact done, {} messages remaining ({} -> {} est. tokens)",
                    messages.len(),
                    tokens_before,
                    tokens_after
                );
            } else {
                crate::log_lifecycle!(
                    warn,
                    "Auto-compact made no progress ({} -> {} est. tokens), leaving history untouched",
                    tokens_before,
                    tokens_after
                );
            }
        }
    }

    if let Some(msg) = user_msg {
        messages.push(msg);
    }
    if compacted {
        crate::engine::transcript_persist::persist_compacted_transcript(
            config.session_id.as_deref(),
            config.sessions_dir.as_deref(),
            messages,
        )
        .await;
    }
    let status = if compacted {
        "✅ Compaction complete — retrying...\n\n"
    } else {
        "⚠️ Compaction made no progress — retrying with unchanged context...\n\n"
    };
    let _ = tx
        .send(EngineEvent::AssistantChunk {
            content: status.to_string(),
            tool_use_id: None,
        })
        .await;
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
