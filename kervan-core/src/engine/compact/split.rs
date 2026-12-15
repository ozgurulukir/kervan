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

/// Unified split boundary for every compaction path.
///
/// Count policy retains up to `keep_recent` messages. When the history is
/// over budget the retained recent window is additionally capped to half of
/// the history's estimated tokens: walking backwards from the newest message,
/// older messages move into the summarized prefix once the cap would be
/// crossed. This lets a few giant messages (or a short history) still shrink
/// under compaction instead of failing as `compact_no_progress`.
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
    let total_tokens = estimate_tokens(messages);
    let token_cap = if over_budget && total_tokens > 0 {
        total_tokens / 2
    } else {
        total_tokens
    };

    let mut split = len;
    let mut retained_tokens = 0u64;
    for (retained_count, i) in (0..len).rev().enumerate() {
        if retained_count >= keep_limit {
            break;
        }
        let msg_tokens = estimate_tokens(std::slice::from_ref(&messages[i]));
        let next_tokens = retained_tokens.saturating_add(msg_tokens);
        if over_budget && total_tokens > 0 && next_tokens > token_cap {
            // Over budget: stop retaining even if the window has no messages
            // yet, so a single giant newest message can still be summarized.
            break;
        }
        retained_tokens = next_tokens;
        split = i;
    }
    adjust_compact_split(messages, split)
}
