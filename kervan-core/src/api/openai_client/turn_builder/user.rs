//! User-turn conversion for [`OpenAiTurn`] (#1055 slice 2).
//!
//! The body is the former user-message free function moved
//! verbatim onto the builder (same field omission rules, same
//! defaults, same in-band tool-error marking).

use serde_json::{json, Value};

use super::OpenAiTurn;

impl OpenAiTurn {
    /// Convert an Anthropic user message (content blocks or plain string)
    /// into one or more OpenAI messages.
    pub(crate) fn user_message(content: &Value) -> Vec<Value> {
        let mut messages: Vec<Value> = Vec::new();
        // Handle content blocks (may include text, tool_result, image, document)
        if let Some(arr) = content.as_array() {
            // Collect multimodal parts for a single user message
            let mut parts: Vec<Value> = Vec::new();

            for block in arr {
                let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match block_type {
                    "tool_result" => {
                        // Tool results become separate "tool" role messages
                        // Flush any accumulated parts first
                        if !parts.is_empty() {
                            messages.push(
                                json!({"role": "user", "content": Value::Array(parts.clone())}),
                            );
                            parts.clear();
                        }
                        let tool_call_id = block
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let output = block.get("content").cloned().unwrap_or(Value::Null);
                        let mut output_str = if output.is_string() {
                            output.as_str().unwrap_or("").to_string()
                        } else {
                            serde_json::to_string(&output).unwrap_or_default()
                        };
                        // Anthropic carries failure in the block's `is_error`
                        // flag; the OpenAI `tool` role has no equivalent, so
                        // mark it in-band or the model cannot tell a failed
                        // call from a successful one.
                        let is_error = block
                            .get("is_error")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if is_error && !output_str.starts_with("[Tool execution failed]") {
                            output_str = format!("[Tool execution failed]\n{}", output_str);
                        }
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_call_id,
                            "content": output_str,
                        }));
                    }
                    "text" => {
                        let text = block.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        parts.push(json!({"type": "text", "text": text}));
                    }
                    "image" => {
                        // Convert Anthropic image format to OpenAI image_url format
                        if let Some(source) = block.get("source") {
                            let media_type = source
                                .get("media_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("image/png");
                            let data = source.get("data").and_then(|v| v.as_str()).unwrap_or("");
                            let data_url = format!("data:{};base64,{}", media_type, data);
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": {"url": data_url}
                            }));
                        }
                    }
                    "document" => {
                        // OpenAI doesn't natively support document blocks;
                        // include as text description noting the document was attached
                        if let Some(source) = block.get("source") {
                            let media_type = source
                                .get("media_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("application/octet-stream");
                            // For models that support it, pass as image_url with data URI
                            // Otherwise fall back to a text note
                            let data = source.get("data").and_then(|v| v.as_str()).unwrap_or("");
                            if media_type == "application/pdf" {
                                // Some OpenAI-compatible APIs support PDF via file content
                                let data_url = format!("data:{};base64,{}", media_type, data);
                                parts.push(json!({
                                    "type": "image_url",
                                    "image_url": {"url": data_url}
                                }));
                            } else {
                                parts.push(json!({
                                    "type": "text",
                                    "text": format!(
                                        "[Unsupported attached document: {}; content omitted]",
                                        media_type
                                    )
                                }));
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Flush remaining parts
            if !parts.is_empty() {
                if parts.len() == 1 && parts[0].get("type").and_then(|t| t.as_str()) == Some("text")
                {
                    // Single text part: send as plain string for compatibility
                    messages.push(json!({"role": "user", "content": parts[0]["text"].clone()}));
                } else {
                    messages.push(json!({"role": "user", "content": Value::Array(parts)}));
                }
            }
            if arr.is_empty() {
                messages.push(json!({"role": "user", "content": ""}));
            }
        } else {
            // Plain string content
            messages.push(json!({"role": "user", "content": content}));
        }
        messages
    }
}
