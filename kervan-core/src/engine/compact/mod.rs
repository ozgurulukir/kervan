mod micro;
pub mod pre_query;
mod split;
pub mod strategies;
mod summary_stream;

use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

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

use crate::api::protocol::CreateMessageRequest;
use summary_stream::engine_error;

use crate::engine::api_builder::build_api_request;
use crate::engine::query_engine::{
    estimate_tokens, format_messages_for_summary, EngineError, EngineEvent, QueryLoopConfig,
};
use crate::models::message::{Message, MessageContent};
pub(crate) use summary_stream::collect_summary_text;

/// Compact messages in-place via API and a boundary; uses the shared
/// token-aware split and commits only when estimated tokens drop. `over_budget`
/// must come from the caller's budget signal, not a fresh chars/4 estimate.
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
        return Err(engine_error(
            "compact_no_progress",
            "Compaction made no progress: no old messages to summarize".to_string(),
        ));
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

    // Fresh rules snapshot: the submit-time one is stale by compact time (#1198).
    let mut compact_config = config.clone();
    compact_config.recent_messages_for_rules =
        crate::engine::failover::recent_messages_snapshot(messages);
    let main_request = build_api_request(messages, &compact_config);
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

    // Same bound as the main API call (failover.rs): the abort select! only
    // fires once stream events arrive, so a stalling provider would wedge the
    // turn with Ctrl+C ignored. No reqwest timeout — it would break the
    // long-lived main streaming calls sharing this client.
    let timeout_secs = crate::engine::stream_ingest::stream_timeout_secs(config);
    let summary_round_trip = async {
        let stream = config
            .api_client
            .create_message_stream(request)
            .await
            .map_err(|e| {
                engine_error(
                    "compact_failed",
                    format!("Failed to call summary API: {}", e),
                )
            })?;
        collect_summary_text(stream, config.abort_rx.clone()).await
    };
    let summary_text = match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        summary_round_trip,
    )
    .await
    {
        Ok(Ok(text)) => text,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(engine_error(
                "compact_failed",
                format!("Summary API call timed out after {}s", timeout_secs),
            ));
        }
    };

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
        return Err(engine_error(
            "compact_no_progress",
            format!(
                "Compaction made no progress: estimated tokens did not drop ({} -> {})",
                tokens_before, tokens_after
            ),
        ));
    }
    *messages = candidate;
    crate::engine::transcript_persist::persist_for_config(config, messages).await;

    let _ = tx.send(EngineEvent::Progress {
        tool_use_id: String::new(),
        data: serde_json::json!({"message": format!("Context compacted: {} messages summarized ({} -> {} est. tokens)", old_count, tokens_before, tokens_after)}),
    }).await;

    Ok(())
}

/// Outcome of [`context_overflow_compact`]: whether the retry may proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowCompactOutcome {
    Compacted,
    NoProgress,
    Aborted,
}

/// Compact on context window overflow and retry the query.
pub async fn context_overflow_compact(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
) -> OverflowCompactOutcome {
    crate::log_lifecycle!(info, "Context window exceeded, auto-compacting...");
    let _ = tx
        .send(EngineEvent::AssistantChunk {
            content: "🗜️ Context window full — auto-compacting conversation history...\n"
                .to_string(),
            tool_use_id: None,
        })
        .await;

    let trailing_assistant = if matches!(
        messages.last().map(|m| &m.content),
        Some(MessageContent::Assistant { .. })
    ) {
        messages.pop()
    } else {
        None
    };
    let user_msg = messages.pop();

    let keep_recent: usize =
        adaptive_keep_recent(&config.adaptive_compact).min(messages.len().saturating_sub(2).max(1));
    let tokens_before = estimate_tokens(messages);
    let split = token_aware_compact_split(messages, keep_recent, true);
    let mut compacted = false;
    let mut aborted = false;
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
        let timeout_secs = crate::engine::stream_ingest::stream_timeout_secs(config);
        let summary_result =
            match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), async move {
                let stream = compact_api_client
                    .create_message_stream(summary_request)
                    .await
                    .map_err(|e| engine_error("compact_failed", format!("{}", e)))?;
                collect_summary_text(stream, compact_abort_rx).await
            })
            .await
            {
                Ok(inner) => inner,
                Err(_) => Err(engine_error(
                    "compact_failed",
                    format!("Compact summary call timed out after {}s", timeout_secs),
                )),
            };

        let candidate = match summary_result {
            Ok(summary_text) => {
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
            Err(e) if e.code == "compact_aborted" => {
                aborted = true;
                None
            }
            Err(_) => {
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

    if aborted {
        // Restore in original order: user prompt was popped after the
        // trailing assistant, so it goes back first (#1184 review).
        if let Some(msg) = user_msg {
            messages.push(msg);
        }
        if let Some(msg) = trailing_assistant {
            messages.push(msg);
        }
    } else if let Some(msg) = user_msg {
        messages.push(msg);
    }
    if compacted {
        crate::engine::transcript_persist::persist_for_config(config, messages).await;
    }
    let status = if aborted {
        "⚠️ Compaction aborted — history unchanged.\n\n"
    } else if compacted {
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
    if aborted {
        OverflowCompactOutcome::Aborted
    } else if compacted {
        OverflowCompactOutcome::Compacted
    } else {
        OverflowCompactOutcome::NoProgress
    }
}

#[cfg(test)]
mod tests;
