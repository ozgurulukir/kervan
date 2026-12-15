use serde_json::Value;

use crate::engine::query_engine::MicroCompactConfig;
use crate::models::message::{ContentBlock, Message, MessageContent};

/// Tool names whose tool_result payloads are exempt from micro-compaction
/// placeholdering (#324): a skill activation carries load-bearing
/// instructions that are small in count but expensive to lose — clearing
/// the payload silently corrupts behavior for no meaningful size win.
/// Scope: `micro_compact` only. API-level compaction still drops old
/// turns; the documented recovery is re-activation via the Skill tool.
pub const MICRO_COMPACT_EXEMPT_TOOLS: [&str; 1] = ["Skill"];

/// Stats returned by one `micro_compact` pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MicroCompactStats {
    pub cleared: usize,
    pub chars_freed: usize,
}

impl MicroCompactStats {
    pub fn changed(&self) -> bool {
        self.cleared > 0
    }
}

fn record_clear(stats: &mut MicroCompactStats, before_chars: usize, after_chars: usize) {
    stats.cleared += 1;
    stats.chars_freed += before_chars.saturating_sub(after_chars);
}

/// Micro-compaction — strip large payloads from old messages.
///
/// Replaces large tool results, assistant text blocks, and assistant
/// `tool_use` inputs with a lightweight placeholder when the message is older
/// than `cfg.min_age_secs` AND the serialized payload is larger than
/// `cfg.min_chars`. The last four messages are always kept intact as the
/// current-turn guard. `Skill` payloads stay exempt (#324).
pub fn micro_compact(messages: &mut [Message], cfg: MicroCompactConfig) -> MicroCompactStats {
    let now = std::time::SystemTime::now();
    let threshold = std::time::Duration::from_secs(cfg.min_age_secs);
    let mut stats = MicroCompactStats::default();

    // Skip the last few messages (they are the current turn — keep intact).
    let skip_recent = 4usize;
    let start = messages.len().saturating_sub(skip_recent);

    // tool_use_id → tool name, so the placeholder says WHAT was cleared.
    let mut tool_names: std::collections::HashMap<String, String> = Default::default();
    for msg in messages.iter() {
        if let MessageContent::Assistant { message, .. } = &msg.content {
            for block in &message.content {
                if let ContentBlock::ToolUse { id, name, .. } = block {
                    tool_names.insert(id.clone(), name.clone());
                }
            }
        }
    }

    for msg in messages[..start].iter_mut() {
        let age = match chrono::DateTime::parse_from_rfc3339(&msg.timestamp) {
            Ok(ts) => {
                let msg_time = std::time::SystemTime::from(ts.with_timezone(&chrono::Utc));
                now.duration_since(msg_time)
                    .unwrap_or(std::time::Duration::ZERO)
            }
            Err(_) => continue,
        };

        if age < threshold {
            continue;
        }

        match &mut msg.content {
            MessageContent::User { message, .. } => {
                // Replace large tool-result payloads with a placeholder.
                if let Value::Array(blocks) = &mut message.content {
                    for block in blocks.iter_mut() {
                        if block.get("type").and_then(|v| v.as_str()) != Some("tool_result") {
                            continue;
                        }
                        // #324: exempt tools (Skill) keep their payload —
                        // dropping a skill activation silently loses the
                        // instructions the agent is following.
                        let tool_name = block
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .and_then(|id| tool_names.get(id))
                            .map(String::as_str)
                            .unwrap_or("");
                        if MICRO_COMPACT_EXEMPT_TOOLS.contains(&tool_name) {
                            continue;
                        }
                        let tool_label = if tool_name.is_empty() {
                            String::new()
                        } else {
                            format!("{tool_name} output, ")
                        };
                        if let Some(content) = block.get_mut("content") {
                            let output_chars = content.to_string().chars().count();
                            if output_chars > cfg.min_chars {
                                let placeholder = format!(
                                    "[Old tool result cleared — {}originally {} chars]",
                                    tool_label, output_chars
                                );
                                let placeholder_chars = placeholder.chars().count();
                                *content = serde_json::json!(placeholder);
                                record_clear(&mut stats, output_chars, placeholder_chars);
                            }
                        }
                    }
                }
            }
            MessageContent::Assistant { message, .. } => {
                // A skill-activation message carries load-bearing instructions.
                let has_exempt_tool = message.content.iter().any(|block| {
                    matches!(block, ContentBlock::ToolUse { name, .. }
                        if MICRO_COMPACT_EXEMPT_TOOLS.contains(&name.as_str()))
                });
                for block in message.content.iter_mut() {
                    match block {
                        ContentBlock::Text { text } if !has_exempt_tool => {
                            let text_chars = text.chars().count();
                            if text_chars > cfg.min_chars {
                                let placeholder = format!(
                                    "[Old assistant message cleared — originally {} chars]",
                                    text_chars
                                );
                                let placeholder_chars = placeholder.chars().count();
                                *text = placeholder;
                                record_clear(&mut stats, text_chars, placeholder_chars);
                            }
                        }
                        ContentBlock::ToolUse { name, input, .. } => {
                            if MICRO_COMPACT_EXEMPT_TOOLS.contains(&name.as_str()) {
                                continue;
                            }
                            let input_chars = serde_json::to_string(input)
                                .unwrap_or_default()
                                .chars()
                                .count();
                            if input_chars > cfg.min_chars {
                                let new_input = serde_json::json!({
                                    "_truncated": format!(
                                        "[Old tool input cleared — {} input, originally {} chars]",
                                        name, input_chars
                                    )
                                });
                                let new_chars = serde_json::to_string(&new_input)
                                    .unwrap_or_default()
                                    .chars()
                                    .count();
                                *input = new_input;
                                record_clear(&mut stats, input_chars, new_chars);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    stats
}
