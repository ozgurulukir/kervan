//! Provider-native request building for the OpenAI adapter (#1055
//! slice 2).
//!
//! [`OpenAiTurn`] precomputes the dialect flags for one request —
//! reasoning-model classification, DeepSeek classification, the
//! OpenRouter endpoint check, and the thinking budget — then builds
//! the closed OpenAI wire body from them. It absorbs the former
//! request/system/other/tools conversion free functions (inlined
//! below) and hosts the former user/assistant conversion bodies as
//! methods (see the `user` and `assistant` submodules). No
//! behavior change: the body key set,
//! field omission rules, and defaults are exactly as before.
//!
//! The block-level Anthropic thinking `signature` is never emitted
//! on this wire (it has no slot here); OpenRouter
//! `reasoning_details` entries replay verbatim, inner signatures
//! included, on OpenRouter endpoints only (#1055).

use serde_json::{json, Value};

use super::{is_deepseek_model, is_reasoning_model, CreateMessageRequest};

mod assistant;
mod user;

/// Per-request dialect flags plus thinking-budget state for one
/// OpenAI chat-completion build.
pub(super) struct OpenAiTurn {
    /// `is_reasoning_model(model)`: o1/o3/o4/gpt-5 leaf prefixes.
    reasoning_model: bool,
    /// `is_deepseek_model(model)`: leaf contains `deepseek`.
    deepseek_model: bool,
    /// Endpoint dialect (OpenRouter), from the client — checked
    /// before the model-derived flags, as before.
    is_openrouter: bool,
    /// Outer `Some` = the request carried a `thinking` field (the
    /// "present but budgetless" state is preserved); inner `Some` =
    /// a numeric `budget_tokens`.
    thinking: Option<Option<u64>>,
}

impl OpenAiTurn {
    pub(super) fn new(model: &str, is_openrouter: bool, thinking: Option<&Value>) -> Self {
        Self {
            reasoning_model: is_reasoning_model(model),
            deepseek_model: is_deepseek_model(model),
            is_openrouter,
            thinking: thinking.map(|t| t.get("budget_tokens").and_then(|v| v.as_u64())),
        }
    }

    /// Build the OpenAI chat-completion body. Key set is closed:
    /// `model`, `messages`, `stream: true`,
    /// `stream_options.include_usage`, exactly one of
    /// `max_tokens` / `max_completion_tokens`, optional `tools`
    /// (only when Some and non-empty), and optional `reasoning`
    /// XOR `reasoning_effort`. No `tool_choice`.
    pub(super) fn build(&self, req: &CreateMessageRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();

        // System prompt. Reasoning models (o-series, GPT-5) take it as a
        // `developer` message; `system` is rejected or ignored there.
        if let Some(system_blocks) = &req.system {
            let role = if self.reasoning_model {
                "developer"
            } else {
                "system"
            };
            messages.extend(Self::system_message(system_blocks, role));
        }

        // Conversation messages
        for msg in &req.messages {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            let content = &msg["content"];

            match role {
                "user" => messages.extend(Self::user_message(content)),
                "assistant" => messages.extend(self.assistant_message(content)),
                _ => messages.push(Self::other_message(role, content)),
            }
        }

        // Tools
        let tools = Self::tools(&req.tools);

        // Reasoning models reject `max_tokens` outright (400); the
        // replacement parameter covers reasoning tokens too.
        let token_field = if self.reasoning_model {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        body[token_field] = json!(req.max_tokens);

        if let Some(tools) = tools {
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools);
            }
        }

        // Thinking dialect: the protocol `thinking` field is
        // Anthropic-shaped ({"type":"enabled","budget_tokens":N}).
        // Translate it where an equivalent knob exists instead of
        // silently dropping it: OpenRouter takes reasoning.max_tokens,
        // OpenAI reasoning models take a budget-mapped reasoning_effort.
        // Other providers have no equivalent and ignore the field, as
        // before. Precedence: OpenRouter first, then the reasoning
        // model effort bands (>=10000 high / >=4000 medium / else low,
        // where "else" includes present-but-budgetless).
        if let Some(budget) = self.thinking {
            if self.is_openrouter {
                if let Some(budget) = budget {
                    body["reasoning"] = json!({"max_tokens": budget});
                }
            } else if self.reasoning_model {
                let effort = match budget {
                    Some(b) if b >= 10000 => "high",
                    Some(b) if b >= 4000 => "medium",
                    _ => "low",
                };
                body["reasoning_effort"] = json!(effort);
            }
        }

        body
    }

    /// One system/developer message from the system blocks (joined
    /// with `\n\n`), omitted when the joined text is empty. `role`
    /// is caller-chosen: `developer` for reasoning models, `system`
    /// otherwise.
    fn system_message(system_blocks: &[Value], role: &str) -> Vec<Value> {
        let mut messages: Vec<Value> = Vec::new();
        let system_text: String = system_blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n\n");
        if !system_text.is_empty() {
            messages.push(json!({"role": role, "content": system_text}));
        }
        messages
    }

    /// A mid-conversation system or other-role message.
    ///
    /// Mid-conversation system messages (e.g. CompactBoundary) become user
    /// messages, since many OpenAI-compatible APIs (GLM, etc.) only allow
    /// system role at the start of the conversation.
    fn other_message(role: &str, content: &Value) -> Value {
        if role == "system" {
            let text = match content {
                Value::String(s) => s.clone(),
                _ => serde_json::to_string(content).unwrap_or_default(),
            };
            json!({"role": "user", "content": format!("[System context]\n{}", text)})
        } else {
            json!({"role": role, "content": content})
        }
    }

    /// Anthropic tool definitions to OpenAI function tool definitions.
    /// Defaults: name `unknown`, description `""`, parameters
    /// `{"type":"object"}`.
    fn tools(tools: &Option<Vec<Value>>) -> Option<Vec<Value>> {
        tools.as_ref().map(|tools| {
            tools
                .iter()
                .map(|t| {
                    let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("unknown");
                    let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                    let schema = t
                        .get("input_schema")
                        .cloned()
                        .unwrap_or(json!({"type": "object"}));
                    json!({
                        "type": "function",
                        "function": {
                            "name": name,
                            "description": desc,
                            "parameters": schema,
                        }
                    })
                })
                .collect()
        })
    }
}
