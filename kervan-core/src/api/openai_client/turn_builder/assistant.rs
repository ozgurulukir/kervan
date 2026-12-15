//! Assistant-turn conversion for [`OpenAiTurn`] (#1055 slice 2).
//!
//! The body is the former assistant-message free function
//! moved verbatim onto the builder, with the model/endpoint dialect
//! checks reading the builder's precomputed flags instead of
//! parameters. The block-level thinking `signature` is never read
//! here (Anthropic dialect, no slot on this wire — #1055), while
//! OpenRouter `reasoning_details` entries replay verbatim,
//! inner signatures included.

use serde_json::{json, Value};

use super::OpenAiTurn;

impl OpenAiTurn {
    /// Convert an Anthropic assistant message into an OpenAI assistant message.
    ///
    /// Dialect rules encoded here:
    /// - Strict OpenAI-compatible providers reject an assistant message
    ///   whose `content` is empty even when it carries `tool_calls` or
    ///   reasoning ("must not be empty"), so a tool/reasoning-only turn
    ///   gets a single-space content instead of an omitted/empty one.
    /// - `reasoning_content` is DeepSeek's field and a direct DeepSeek
    ///   endpoint requires it present (even empty) in thinking mode;
    ///   other providers get it only when there is reasoning to replay.
    ///   OpenRouter takes the plaintext under `reasoning` instead —
    ///   including for DeepSeek models it serves, so the endpoint check
    ///   wins over the model check.
    pub(crate) fn assistant_message(&self, content: &Value) -> Vec<Value> {
        let mut messages: Vec<Value> = Vec::new();
        // Convert assistant content blocks to OpenAI format
        if let Some(arr) = content.as_array() {
            let mut text_parts = Vec::new();
            let mut tool_calls = Vec::new();
            let mut reasoning_parts = Vec::new();
            // Provider-native detail entries preserved on thinking
            // blocks (#1055), replayed verbatim on OpenRouter below.
            let mut reasoning_details: Vec<Value> = Vec::new();

            for block in arr {
                let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match block_type {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                            text_parts.push(t.to_string());
                        }
                    }
                    "tool_use" => {
                        let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let input = block.get("input").cloned().unwrap_or(json!({}));
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": serde_json::to_string(&input).unwrap_or_default(),
                            }
                        }));
                    }
                    "thinking" => {
                        if let Some(t) = block.get("thinking").and_then(|v| v.as_str()) {
                            reasoning_parts.push(t.to_string());
                        }
                        if let Some(details) =
                            block.get("reasoning_details").and_then(|d| d.as_array())
                        {
                            reasoning_details.extend(details.iter().cloned());
                        }
                    }
                    _ => {}
                }
            }

            let mut msg = json!({"role": "assistant"});
            let text = text_parts.join("");
            // Single-space guard for tool/reasoning-only turns (see above).
            msg["content"] = Value::String(if text.is_empty() {
                " ".to_string()
            } else {
                text
            });
            if !tool_calls.is_empty() {
                msg["tool_calls"] = Value::Array(tool_calls);
            }
            let reasoning = reasoning_parts.join("");
            // Field-name precedence: the endpoint's dialect wins over the
            // model's origin. A DeepSeek model served *by OpenRouter*
            // replays under OpenRouter's `reasoning`; only a direct
            // DeepSeek endpoint requires `reasoning_content` present
            // (even empty) on every assistant message.
            if self.is_openrouter {
                if !reasoning_details.is_empty() {
                    // Structured entries win over the plaintext field
                    // (mirrors the inbound dedup): replay verbatim,
                    // signature/encrypted payloads included (#1055).
                    msg["reasoning_details"] = Value::Array(reasoning_details);
                } else if !reasoning.is_empty() {
                    msg["reasoning"] = Value::String(reasoning);
                }
            } else if self.deepseek_model || !reasoning.is_empty() {
                msg["reasoning_content"] = Value::String(reasoning);
            }
            messages.push(msg);
        } else {
            messages.push(json!({"role": "assistant", "content": content}));
        }
        messages
    }
}
