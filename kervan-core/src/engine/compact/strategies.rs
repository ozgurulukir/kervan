use serde_json::Value;

use super::split::{
    token_aware_compact_split, DEFAULT_COMPACT_THRESHOLD_TOKENS, DEFAULT_KEEP_RECENT,
};
use crate::engine::query_engine::{estimate_tokens, AdaptiveCompactTracker, CompactResult};
use crate::models::message::{Message, MessageContent};

/// Adaptive compact policy: clamp the tracker's recommendation to a safe
/// band. The tracker starts at 10, matching the historical hardcoded default,
/// so the first compact behaves exactly as before adaptation kicks in.
pub const ADAPTIVE_KEEP_RECENT_MIN: usize = 8;
pub const ADAPTIVE_KEEP_RECENT_MAX: usize = 30;

pub fn adaptive_keep_recent(adaptive: &AdaptiveCompactTracker) -> usize {
    adaptive
        .recommended_keep_recent()
        .clamp(ADAPTIVE_KEEP_RECENT_MIN, ADAPTIVE_KEEP_RECENT_MAX)
}

/// Feed a completed compact back into the tracker so the next keep_recent
/// adapts to observed compression.
///
/// `user_repeated` (did the user re-ask about pre-compact content within 3
/// turns) is recorded as false: that detection signal is not wired yet, so
/// today only the compression-ratio branches of the tracker can fire.
pub fn record_compact_feedback(
    adaptive: &mut AdaptiveCompactTracker,
    messages: &[Message],
    tokens_before: u64,
) {
    let tokens_after = estimate_tokens(messages);
    adaptive.record_compact(
        &CompactResult {
            tokens_saved: tokens_before.saturating_sub(tokens_after),
            summary_tokens: 0,
            tokens_before,
            tokens_after,
        },
        false,
    );
}

/// Lightweight compact path using the session memory summary, over-budget
/// aware. Mutates `messages` only when the retained window actually lowers
/// the estimated token count.
pub fn session_memory_compact_with_budget(
    messages: &mut Vec<Message>,
    summary_text: &str,
    over_budget: bool,
) -> bool {
    if summary_text.is_empty() {
        return false;
    }

    let tokens_before = estimate_tokens(messages);
    // Same boundary guard as the API-driven compaction path (#638): never
    // start the retained window between an assistant tool_use message and
    // its tool_result turn — shift the split so the pair stays together.
    let old_count = token_aware_compact_split(messages, DEFAULT_KEEP_RECENT, over_budget);
    if old_count == 0 || old_count >= messages.len() {
        return false;
    }

    let boundary = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::System {
            subtype: crate::models::message::SystemSubtype::CompactBoundary,
            content: format!("[Session Memory]\n{}", summary_text),
        },
    };

    let recent = messages[old_count..].to_vec();
    let dropped = old_count;
    let mut candidate = Vec::with_capacity(recent.len() + 1);
    candidate.push(boundary);
    candidate.extend(recent);

    let tokens_after = estimate_tokens(&candidate);
    if tokens_after >= tokens_before {
        return false;
    }
    *messages = candidate;

    crate::log_lifecycle!(
        info,
        "Session-memory compact: replaced {} old messages, kept {} recent ({} -> {} tokens)",
        dropped,
        messages.len() - 1,
        tokens_before,
        tokens_after
    );
    true
}

/// Context-free session-memory compaction entry point. Treats histories over
/// the default compaction threshold as over budget so token-aware splitting
/// protects short, giant-message sessions.
pub fn session_memory_compact(messages: &mut Vec<Message>, summary_text: &str) -> bool {
    let over_budget = estimate_tokens(messages) > DEFAULT_COMPACT_THRESHOLD_TOKENS;
    session_memory_compact_with_budget(messages, summary_text, over_budget)
}

/// Reactive compact — drop the oldest turns when all other compaction has
/// failed and we still can't fit the context window.
///
/// Turns are dropped from the oldest end by cumulative token size until the
/// target reduction is met. `None` targets 20% of the history's estimated
/// tokens with a minimum of one turn. At most half the turns are dropped and
/// the newest two turns are always kept.
pub fn reactive_compact(messages: &mut Vec<Message>, target_reduction: Option<usize>) {
    if messages.len() <= 4 {
        return;
    }

    let mut turn_starts: Vec<usize> = Vec::new();
    for (i, msg) in messages.iter().enumerate() {
        if let MessageContent::User {
            message,
            tool_use_result,
            ..
        } = &msg.content
        {
            if tool_use_result.is_none() {
                let is_tool_result_array = match &message.content {
                    Value::Array(arr) => arr
                        .iter()
                        .all(|b| b.get("type").and_then(|v| v.as_str()) == Some("tool_result")),
                    _ => false,
                };
                if !is_tool_result_array {
                    turn_starts.push(i);
                }
            }
        }
    }

    if turn_starts.len() <= 2 {
        return;
    }

    let total_tokens = estimate_tokens(messages) as usize;
    let target_tokens = match target_reduction {
        Some(target) => target.max(1),
        None => (total_tokens / 5).max(1),
    };
    let max_drops = (turn_starts.len() / 2)
        .max(1)
        .min(turn_starts.len().saturating_sub(2));
    if max_drops == 0 {
        return;
    }

    let mut dropped_turns = 0usize;
    let mut dropped_tokens = 0usize;
    for k in 1..=max_drops {
        let boundary_idx = turn_starts[k];
        let segment_start = if k == 1 { 0 } else { turn_starts[k - 1] };
        dropped_tokens = dropped_tokens
            .saturating_add(estimate_tokens(&messages[segment_start..boundary_idx]) as usize);
        dropped_turns = k;
        if dropped_tokens >= target_tokens {
            break;
        }
    }

    if dropped_turns == 0 || dropped_turns >= turn_starts.len() {
        return;
    }

    let drop_to = turn_starts[dropped_turns];
    crate::log_lifecycle!(
        info,
        "Reactive compact: dropping {} oldest turns ({} messages, ~{} tokens)",
        dropped_turns,
        drop_to,
        dropped_tokens
    );
    *messages = messages[drop_to..].to_vec();
}

/// Keep at most the last `max_chars` bytes worth of `text`, cutting at a
/// UTF-8 character boundary and marking what was omitted.
pub fn tail_chars(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_string();
    }
    let mut start = text.len() - max_chars;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[...earlier conversation omitted...]\n{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::compact::adjust_compact_split;
    use crate::models::message::{
        ApiAssistantMessage, ApiUserMessage, ContentBlock, MessageContent, SystemSubtype,
    };

    #[test]
    fn adjust_compact_split_handles_intervening_system_message_before_tool_result() {
        let messages = vec![
            Message {
                uuid: "1".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".into(),
                        content: serde_json::json!("run tool"),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
            Message {
                uuid: "2".into(),
                timestamp: "2026-01-01T00:00:01Z".into(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".into(),
                        content: vec![ContentBlock::ToolUse {
                            id: "tool-1".into(),
                            name: "Bash".into(),
                            input: serde_json::json!({}),
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            Message {
                uuid: "3".into(),
                timestamp: "2026-01-01T00:00:02Z".into(),
                content: MessageContent::System {
                    subtype: SystemSubtype::CompactBoundary,
                    content: "intervening system note".into(),
                },
            },
            Message {
                uuid: "4".into(),
                timestamp: "2026-01-01T00:00:03Z".into(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".into(),
                        content: serde_json::json!([
                            {"type": "tool_result", "tool_use_id": "tool-1", "content": "ok"}
                        ]),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
            Message {
                uuid: "5".into(),
                timestamp: "2026-01-01T00:00:04Z".into(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".into(),
                        content: vec![ContentBlock::Text {
                            text: "done".into(),
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
        ];

        // Splitting at index 3 puts the System message at split-1 and the
        // tool_result for tool-1 at split; adjust_compact_split must advance
        // past the tool_result so messages[split..] does not start with an
        // orphaned tool_result.
        let adjusted = adjust_compact_split(&messages, 3);
        assert_eq!(adjusted, 4);
    }

    #[test]
    fn adjust_compact_split_rewinds_to_assistant_at_zero_when_tool_result_is_last() {
        let messages = vec![
            Message {
                uuid: "1".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".into(),
                        content: vec![ContentBlock::ToolUse {
                            id: "tool-1".into(),
                            name: "Bash".into(),
                            input: serde_json::json!({}),
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            Message {
                uuid: "2".into(),
                timestamp: "2026-01-01T00:00:01Z".into(),
                content: MessageContent::System {
                    subtype: SystemSubtype::CompactBoundary,
                    content: "intervening system note".into(),
                },
            },
            Message {
                uuid: "3".into(),
                timestamp: "2026-01-01T00:00:02Z".into(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".into(),
                        content: serde_json::json!([
                            {"type": "tool_result", "tool_use_id": "tool-1", "content": "ok"}
                        ]),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
        ];

        let adjusted = adjust_compact_split(&messages, 2);
        assert_eq!(adjusted, 0);
    }

    #[test]
    fn adjust_compact_split_handles_non_assistant_between_tool_results() {
        let messages = vec![
            Message {
                uuid: "1".into(),
                timestamp: "2026-01-01T00:00:00Z".into(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".into(),
                        content: vec![
                            ContentBlock::ToolUse {
                                id: "tool-1".into(),
                                name: "Bash".into(),
                                input: serde_json::json!({}),
                            },
                            ContentBlock::ToolUse {
                                id: "tool-2".into(),
                                name: "Read".into(),
                                input: serde_json::json!({}),
                            },
                        ],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            Message {
                uuid: "2".into(),
                timestamp: "2026-01-01T00:00:01Z".into(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".into(),
                        content: serde_json::json!([
                            {"type": "tool_result", "tool_use_id": "tool-1", "content": "ok1"}
                        ]),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
            Message {
                uuid: "3".into(),
                timestamp: "2026-01-01T00:00:02Z".into(),
                content: MessageContent::System {
                    subtype: SystemSubtype::CompactBoundary,
                    content: "intervening system note".into(),
                },
            },
            Message {
                uuid: "4".into(),
                timestamp: "2026-01-01T00:00:03Z".into(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".into(),
                        content: serde_json::json!([
                            {"type": "tool_result", "tool_use_id": "tool-2", "content": "ok2"}
                        ]),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
            Message {
                uuid: "5".into(),
                timestamp: "2026-01-01T00:00:04Z".into(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".into(),
                        content: vec![ContentBlock::Text {
                            text: "done".into(),
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
        ];

        let adjusted = adjust_compact_split(&messages, 1);
        assert_eq!(adjusted, 4);
    }
}
