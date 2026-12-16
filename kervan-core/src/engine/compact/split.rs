use crate::engine::query_engine::estimate_tokens;
use crate::engine::tool_loop::extract_tool_result_ids;
use crate::models::message::{ContentBlock, Message, MessageContent};

/// Adjust the compaction split point to avoid splitting between tool calls and
/// their results. If an assistant message contains tool_use blocks, all
/// corresponding tool_result messages must either be before or after the split.
pub fn adjust_compact_split(messages: &[Message], split: usize) -> usize {
    let mut split = split;
    if split > 0 && split < messages.len() {
        if let MessageContent::Assistant { message, .. } = &messages[split - 1].content {
            // Extract all tool_use IDs from the assistant message
            let tool_use_ids: Vec<&str> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .collect();

            if !tool_use_ids.is_empty() {
                // Scan forward to find all corresponding tool_result messages
                let mut found_results: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let mut next_idx = split;

                while next_idx < messages.len() {
                    if let MessageContent::User { message, .. } = &messages[next_idx].content {
                        let result_ids = extract_tool_result_ids(message);
                        for id in result_ids {
                            if tool_use_ids.contains(&id.as_str()) {
                                found_results.insert(id);
                            }
                        }
                        // Stop if we've found all tool_use results
                        if found_results.len() == tool_use_ids.len() {
                            break;
                        }
                    }
                    next_idx += 1;
                }

                // Adjust split to include all tool_result messages in old_messages
                // Otherwise, move the assistant message to recent_messages
                if found_results.len() == tool_use_ids.len() {
                    split = next_idx + 1;
                } else if split > 1 {
                    split -= 1;
                }
            }
        }
    }

    // Ensure no User `tool_result` in `messages[split..]` references a
    // `tool_use` ID in `messages[..split]` — even when a non-assistant message
    // sits between the Assistant `ToolUse` and the User `tool_result` (#750).
    while split > 0 && split < messages.len() {
        let orphan = messages[split..]
            .iter()
            .enumerate()
            .find_map(|(offset, msg)| {
                let MessageContent::User { message, .. } = &msg.content else {
                    return None;
                };
                let result_ids = extract_tool_result_ids(message);
                if result_ids.is_empty() {
                    return None;
                }
                let assistant_idx = messages[..split].iter().enumerate().find_map(|(i, m)| {
                    if let MessageContent::Assistant { message, .. } = &m.content {
                        let has_match = message.content.iter().any(|block| match block {
                            ContentBlock::ToolUse { id, .. } => {
                                result_ids.iter().any(|rid| rid == id)
                            }
                            _ => false,
                        });
                        if has_match {
                            return Some(i);
                        }
                    }
                    None
                })?;
                Some((split + offset, assistant_idx))
            });

        let Some((result_idx, assistant_idx)) = orphan else {
            break;
        };

        if result_idx + 1 < messages.len() {
            split = result_idx + 1;
        } else {
            split = assistant_idx;
            break;
        }
    }
    split
}

/// Default number of recent messages kept by compaction policy when the
/// caller has no adaptive keep count. Matches `AdaptiveCompactTracker::new`.
pub const DEFAULT_KEEP_RECENT: usize = 10;

/// Default compaction threshold (200K context window × 0.7) used by the
/// context-free `session_memory_compact` entry point. Callers that know the
/// configured window use `session_memory_compact_with_budget` instead.
pub const DEFAULT_COMPACT_THRESHOLD_TOKENS: u64 = 140_000;

/// True when `estimate` exceeds the compact threshold derived from the
/// configured context window and ratio.
pub fn exceeds_compact_threshold(estimate: u64, context_window: u64, threshold_ratio: f64) -> bool {
    let threshold = (context_window as f64 * threshold_ratio) as u64;
    estimate > threshold
}

/// Start index of the atomic retained unit ending at `idx`: a User
/// `tool_result` message drags its matching Assistant `tool_use` message (and
/// anything between them) into the same unit, so the retained window can never
/// begin between a tool call and its result.
fn retained_unit_start(messages: &[Message], idx: usize) -> usize {
    let MessageContent::User { message, .. } = &messages[idx].content else {
        return idx;
    };
    let result_ids = extract_tool_result_ids(message);
    if result_ids.is_empty() {
        return idx;
    }
    messages[..idx]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, candidate)| match &candidate.content {
            MessageContent::Assistant { message, .. }
                if message.content.iter().any(|block| match block {
                    ContentBlock::ToolUse { id, .. } => result_ids.iter().any(|rid| rid == id),
                    _ => false,
                }) =>
            {
                Some(i)
            }
            _ => None,
        })
        .unwrap_or(idx)
}

/// Unified split boundary for every compaction path.
///
/// Count policy retains up to `keep_recent` messages. When the history is
/// over budget the retained recent window is additionally capped to half of
/// the history's estimated tokens: walking backwards from the newest message,
/// older messages move into the summarized prefix once the cap would be
/// crossed. This lets a few giant messages (or a short history) still shrink
/// under compaction instead of failing as `compact_no_progress`.
///
/// The newest message (or trailing tool_use/tool_result turn) is always
/// retained, even when it alone exceeds the cap, so a split can never consume
/// the entire history. Returns `0` when there is no old prefix to summarize.
///
/// The resulting index is passed through `adjust_compact_split` so no path
/// can split a tool_use/tool_result pair or leave an orphaned tool_result.
pub fn token_aware_compact_split(
    messages: &[Message],
    keep_recent: usize,
    over_budget: bool,
) -> usize {
    let len = messages.len();
    if len == 0 {
        return 0;
    }
    if !over_budget && len <= keep_recent {
        return 0;
    }
    let keep_limit = keep_recent.min(len);
    if keep_limit == 0 {
        return 0;
    }

    let total_tokens = estimate_tokens(messages);
    let token_cap = if over_budget && total_tokens > 0 {
        total_tokens / 2
    } else {
        total_tokens
    };

    let mut split = len;
    let mut retained_messages = 0usize;
    let mut retained_tokens = 0u64;
    let mut cursor = len;
    while cursor > 0 {
        if retained_messages >= keep_limit {
            break;
        }
        let end = cursor - 1;
        let start = retained_unit_start(messages, end);
        let unit_len = end - start + 1;
        if retained_messages > 0 && retained_messages + unit_len > keep_limit {
            break;
        }
        let unit_tokens = estimate_tokens(&messages[start..=end]);
        let next_tokens = retained_tokens.saturating_add(unit_tokens);
        if over_budget && total_tokens > 0 && next_tokens > token_cap && retained_messages > 0 {
            // Over budget: stop retaining older messages once the cap would
            // be crossed. The first unit (the newest message/turn) is always
            // kept, so the split never consumes the entire history.
            break;
        }
        retained_tokens = next_tokens;
        retained_messages += unit_len;
        split = start;
        cursor = start;
    }

    let adjusted = adjust_compact_split(messages, split);
    if adjusted >= len {
        // Safety net: an empty retained window is never a valid split.
        return 0;
    }
    adjusted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::message::ApiUserMessage;
    use serde_json::Value;

    fn plain_user(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(text.to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    #[test]
    fn token_aware_split_always_retains_a_suffix() {
        let messages: Vec<Message> = (0..12).map(|i| plain_user(&format!("m{i}"))).collect();
        let split = token_aware_compact_split(&messages, DEFAULT_KEEP_RECENT, false);
        assert!(split < messages.len());
        assert!(split > 0);
    }

    #[test]
    fn over_budget_split_leaves_no_old_messages_on_tiny_history() {
        let messages = vec![plain_user("only")];
        let split = token_aware_compact_split(&messages, DEFAULT_KEEP_RECENT, true);
        assert_eq!(split, 0);
    }
}
