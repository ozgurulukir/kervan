/// OpenAI-compatible API client.
///
/// Translates Kervan's Anthropic-format requests into OpenAI chat completion
/// requests, and translates OpenAI SSE responses back into ApiStreamEvent
/// so that QueryEngine works without changes.
use bytes::Bytes;
use futures::stream::Stream;
use serde_json::{json, Value};
use std::pin::Pin;
use std::task::{Context, Poll};

use super::protocol::{ApiClientConfig, ApiError, ApiStreamEvent, CreateMessageRequest};

const DEFAULT_OPENAI_URL: &str = "https://api.openai.com";

/// TCP connect timeout — fail fast when the endpoint is unreachable.
const OPENAI_CONNECT_TIMEOUT_SECS: u64 = 30;
/// Idle keep-alive window before pooled connections are dropped.
const OPENAI_POOL_IDLE_TIMEOUT_SECS: u64 = 90;
/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (issue #437).
const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Model-id leaf after the last `/` (OpenRouter ids are `vendor/model`).
fn model_leaf(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

/// True for OpenAI reasoning models that reject `max_tokens` (400
/// "Unsupported parameter") and expect `developer` instead of `system`
/// messages: the o-series and GPT-5 family. Works for OpenRouter ids too
/// (`openai/o3` → leaf `o3`).
fn is_reasoning_model(model: &str) -> bool {
    let leaf = model_leaf(model).to_ascii_lowercase();
    leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.starts_with("gpt-5")
}

/// True for DeepSeek models, which require `reasoning_content` to be
/// present on every replayed assistant message while thinking mode is on.
fn is_deepseek_model(model: &str) -> bool {
    model_leaf(model).to_ascii_lowercase().contains("deepseek")
}

/// OpenAI-compatible API client.
pub struct OpenAiClient {
    http_client: reqwest::Client,
    api_key: String,
    base_url: String,
    /// True when the endpoint requires `x-opencode-session`.
    requires_session_header: bool,
    /// True when the endpoint is OpenRouter (its own reasoning dialect).
    is_openrouter: bool,
    /// Client-stable id used when a request carries no session id.
    session_header_fallback: String,
}

impl OpenAiClient {
    pub fn new(config: ApiClientConfig) -> Self {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(OPENAI_CONNECT_TIMEOUT_SECS))
            .pool_idle_timeout(std::time::Duration::from_secs(
                OPENAI_POOL_IDLE_TIMEOUT_SECS,
            ))
            .user_agent("kervan/1.0.0");
        if crate::config::is_http1_only_env() {
            builder = builder.http1_only();
        }
        let http_client = builder.build().expect("Failed to build HTTP client");
        let base_url = config
            .base_url
            .unwrap_or_else(|| DEFAULT_OPENAI_URL.to_string());
        Self {
            http_client,
            api_key: config.api_key,
            requires_session_header: super::is_opencode_endpoint(&base_url),
            is_openrouter: super::is_openrouter_endpoint(&base_url),
            session_header_fallback: uuid::Uuid::new_v4().to_string(),
            base_url,
        }
    }

    /// Resolve the chat completions endpoint from the configured base URL.
    fn chat_completions_url(&self) -> String {
        if self.base_url.contains("/chat/completions") {
            self.base_url.clone()
        } else if self.base_url.ends_with("/v1") || self.base_url.ends_with("/v4") {
            format!("{}/chat/completions", self.base_url)
        } else {
            format!("{}/v1/chat/completions", self.base_url)
        }
    }

    /// Pre-warm the TLS connection pool by sending a lightweight request.
    pub async fn prewarm(&self) {
        let url = self.chat_completions_url();
        match self
            .http_client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("content-type", "application/json")
            .headers(self.session_headers(None))
            .body("{}")
            .send()
            .await
        {
            Ok(_) => crate::log_lifecycle!(info, "API connection pre-warmed (OpenAI)"),
            Err(e) => crate::log_lifecycle!(warn, "API pre-warm failed (non-fatal): {}", e),
        }
    }

    /// Headers the OpenCode gateway requires for routing affinity.
    fn session_headers(&self, session_id: Option<&str>) -> reqwest::header::HeaderMap {
        let mut headers = reqwest::header::HeaderMap::new();
        if self.requires_session_header {
            let value = super::opencode_session_id(session_id, &self.session_header_fallback);
            if let Ok(value) = reqwest::header::HeaderValue::from_str(&value) {
                headers.insert("x-opencode-session", value);
            }
        }
        headers
    }

    /// Convert Anthropic-format request to OpenAI chat completion request.
    fn convert_request(&self, req: &CreateMessageRequest) -> Value {
        let mut messages: Vec<Value> = Vec::new();
        let reasoning_model = is_reasoning_model(&req.model);

        // System prompt. Reasoning models (o-series, GPT-5) take it as a
        // `developer` message; `system` is rejected or ignored there.
        if let Some(system_blocks) = &req.system {
            let role = if reasoning_model {
                "developer"
            } else {
                "system"
            };
            messages.extend(Self::convert_system_message(system_blocks, role));
        }

        // Conversation messages
        for msg in &req.messages {
            let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            let content = &msg["content"];

            match role {
                "user" => messages.extend(Self::convert_user_message(content)),
                "assistant" => messages.extend(Self::convert_assistant_message(
                    content,
                    &req.model,
                    self.is_openrouter,
                )),
                _ => messages.push(Self::convert_other_message(role, content)),
            }
        }

        // Tools
        let tools = Self::convert_tools(&req.tools);

        // Reasoning models reject `max_tokens` outright (400); the
        // replacement parameter covers reasoning tokens too.
        let token_field = if reasoning_model {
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
        // before.
        if let Some(thinking) = &req.thinking {
            let budget = thinking.get("budget_tokens").and_then(|v| v.as_u64());
            if self.is_openrouter {
                if let Some(budget) = budget {
                    body["reasoning"] = json!({"max_tokens": budget});
                }
            } else if reasoning_model {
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

    /// Convert Anthropic system blocks into one system/developer message
    /// (if non-empty). `role` is caller-chosen: `developer` for reasoning
    /// models, `system` otherwise.
    fn convert_system_message(system_blocks: &[Value], role: &str) -> Vec<Value> {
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

    /// Convert an Anthropic user message (content blocks or plain string)
    /// into one or more OpenAI messages.
    fn convert_user_message(content: &Value) -> Vec<Value> {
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
                                    "text": format!("[Attached document: {}]", media_type)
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

    /// Convert an Anthropic assistant message into an OpenAI assistant message.
    ///
    /// Dialect rules encoded here:
    /// - Strict OpenAI-compatible providers reject an assistant message
    ///   whose `content` is empty even when it carries `tool_calls` or
    ///   reasoning ("must not be empty"), so a tool/reasoning-only turn
    ///   gets a single-space content instead of an omitted/empty one.
    /// - `reasoning_content` is DeepSeek's field and DeepSeek requires it
    ///   present (even empty) in thinking mode; other providers get it
    ///   only when there is reasoning to replay. OpenRouter takes the
    ///   plaintext under `reasoning` instead.
    fn convert_assistant_message(content: &Value, model: &str, is_openrouter: bool) -> Vec<Value> {
        let mut messages: Vec<Value> = Vec::new();
        // Convert assistant content blocks to OpenAI format
        if let Some(arr) = content.as_array() {
            let mut text_parts = Vec::new();
            let mut tool_calls = Vec::new();
            let mut reasoning_parts = Vec::new();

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
            if is_deepseek_model(model) {
                // DeepSeek requires reasoning_content on every assistant
                // message while thinking mode is active, even when empty.
                msg["reasoning_content"] = Value::String(reasoning);
            } else if !reasoning.is_empty() {
                if is_openrouter {
                    msg["reasoning"] = Value::String(reasoning);
                } else {
                    msg["reasoning_content"] = Value::String(reasoning);
                }
            }
            messages.push(msg);
        } else {
            messages.push(json!({"role": "assistant", "content": content}));
        }
        messages
    }

    /// Convert a mid-conversation system or other-role message to an OpenAI message.
    ///
    /// Mid-conversation system messages (e.g. CompactBoundary) become user
    /// messages, since many OpenAI-compatible APIs (GLM, etc.) only allow
    /// system role at the start of the conversation.
    fn convert_other_message(role: &str, content: &Value) -> Value {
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

    /// Convert Anthropic tool definitions to OpenAI function tool definitions.
    fn convert_tools(tools: &Option<Vec<Value>>) -> Option<Vec<Value>> {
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

    /// Send a streaming chat completion request and return an ApiStreamEvent stream.
    /// Translates OpenAI SSE format to Anthropic ApiStreamEvent format.
    pub async fn create_message_stream(
        &self,
        request: CreateMessageRequest,
    ) -> Result<OpenAiSseStream, ApiError> {
        let body = self.convert_request(&request);
        let url = self.chat_completions_url();

        let response = self
            .http_client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .headers(self.session_headers(request.session_id.as_deref()))
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::NetworkError(e.to_string()))?;

        let status = response.status().as_u16();
        if !response.status().is_success() {
            let message = response.text().await.unwrap_or_default();
            if status == 400 {
                // Opt-in diagnostics (`KERVAN_DEBUG=1`): log message shape
                // only — roles and payload sizes, never content — so the
                // conversation never escapes the DLP pipeline into logs.
                if super::debug_logging_enabled() {
                    crate::log_lifecycle!(warn, "=== API 400 Bad Request ===");
                    if let Some(msgs) = body.get("messages").and_then(|m| m.as_array()) {
                        for (i, m) in msgs.iter().enumerate() {
                            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("?");
                            let content_len =
                                m.get("content").map(|c| c.to_string().len()).unwrap_or(0);
                            let tc = m
                                .get("tool_calls")
                                .map(|t| format!(" tool_calls:{}", t.to_string().len()))
                                .unwrap_or_default();
                            let tid = m
                                .get("tool_call_id")
                                .and_then(|t| t.as_str())
                                .map(|s| format!(" tool_call_id:{}", s))
                                .unwrap_or_default();
                            crate::log_lifecycle!(
                                info,
                                "  [{}] role={}{}{} content_len={}",
                                i,
                                role,
                                tc,
                                tid,
                                content_len
                            );
                        }
                    }
                    // Provider error text: first line only, truncated.
                    let first_line = message.lines().next().unwrap_or("");
                    let truncated: String = first_line.chars().take(200).collect();
                    crate::log_lifecycle!(warn, "=== Response: {} ===", truncated);
                }
            }
            return Err(match status {
                401 => ApiError::AuthError,
                429 => ApiError::RateLimited,
                400 => ApiError::BadRequest { message },
                500..=599 => ApiError::ServerError { status },
                _ => ApiError::HttpError { status, message },
            });
        }

        Ok(OpenAiSseStream::new(response.bytes_stream()))
    }
}

/// SSE stream that translates OpenAI chat completion chunks to ApiStreamEvent.
pub struct OpenAiSseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    sent_message_start: bool,
    content_index: u32,
    tool_call_states: Vec<ToolCallState>,
    finished: bool,
    pending_events: Vec<Result<ApiStreamEvent, ApiError>>,
    /// Incomplete UTF-8 bytes carried across `Bytes` chunk boundaries.
    pending_bytes: Vec<u8>,
    /// True once a usage-carrying event has been emitted for this stream.
    usage_emitted: bool,
    in_thinking: bool,
    text_started: bool,
    text_block_index: u32,
    /// True once a chunk carried a non-null `finish_reason`. Some
    /// OpenAI-compatible providers end the stream there without sending the
    /// `[DONE]` sentinel; EOF must then be treated as terminal (#560).
    finish_reason_seen: bool,
}

struct ToolCallState {
    index: u32,
    id: String,
    name: String,
    arguments: String,
    started: bool,
}

impl OpenAiSseStream {
    pub(crate) fn new(
        stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(stream),
            buffer: String::new(),
            sent_message_start: false,
            content_index: 0,
            tool_call_states: Vec::new(),
            finished: false,
            pending_events: Vec::new(),
            pending_bytes: Vec::new(),
            usage_emitted: false,
            in_thinking: false,
            text_started: false,
            text_block_index: 0,
            finish_reason_seen: false,
        }
    }

    /// Parse one OpenAI SSE chunk and produce zero or more ApiStreamEvents.
    fn translate_chunk(&mut self, data: &str) -> Vec<Result<ApiStreamEvent, ApiError>> {
        let mut events = Vec::new();

        if data == "[DONE]" {
            self.handle_done(&mut events);
            return events;
        }

        let chunk: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(e) => {
                events.push(Err(ApiError::ParseError(format!("Invalid JSON: {}", e))));
                return events;
            }
        };

        // Mid-stream provider errors arrive as a top-level `error` object
        // on an otherwise-200 stream (OpenRouter does this). Surface them
        // as a stream error instead of silently truncating the turn.
        if let Some(err) = chunk.get("error") {
            if !err.is_null() {
                let raw = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("provider stream error");
                let truncated: String = raw.chars().take(200).collect();
                self.finished = true;
                events.push(Err(ApiError::HttpError {
                    status: 502,
                    message: format!("provider stream error: {}", truncated),
                }));
                return events;
            }
        }

        // Emit message_start on first chunk
        if !self.sent_message_start {
            self.handle_message_start(&chunk, &mut events);
        }

        let choices = chunk.get("choices").and_then(|c| c.as_array());
        if let Some(choices) = choices {
            for choice in choices {
                let delta = &choice["delta"];
                let finish_reason = choice.get("finish_reason").and_then(|v| v.as_str());

                self.handle_text_delta(delta, &mut events);
                self.handle_reasoning_delta(delta, &mut events);
                self.handle_tool_call_deltas(delta, &mut events);
                self.handle_finish_reason(finish_reason, &mut events);
            }
        }

        // The final chunk carries top-level `usage` with an empty `choices`
        // array. Emit it independently so accounting works for every
        // OpenAI-compatible provider (issue #437).
        self.handle_usage(&chunk, &mut events);

        events
    }

    /// Close every open content block (thinking, text and tool calls).
    /// Idempotent: a second call emits nothing (issue #437).
    fn close_open_blocks(&mut self, events: &mut Vec<Result<ApiStreamEvent, ApiError>>) {
        if self.in_thinking {
            events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
            self.in_thinking = false;
        }
        if self.text_started {
            events.push(Ok(ApiStreamEvent::ContentBlockStop {
                index: self.text_block_index,
            }));
            self.text_started = false;
        }
        for tc in &mut self.tool_call_states {
            if tc.started {
                events.push(Ok(ApiStreamEvent::ContentBlockStop { index: tc.index }));
                tc.started = false;
            }
        }
    }

    /// Handle the `[DONE]` sentinel: stop open blocks, then emit message_stop.
    fn handle_done(&mut self, events: &mut Vec<Result<ApiStreamEvent, ApiError>>) {
        if self.finished {
            return;
        }
        self.close_open_blocks(events);
        events.push(Ok(ApiStreamEvent::MessageStop));
        self.finished = true;
    }

    /// Emit the top-level `usage` object exactly once, independent of
    /// `choices`. OpenAI-compatible providers send it in a final chunk whose
    /// `choices` array is empty, so reading usage only inside the choice loop
    /// drops all token accounting (issue #437).
    fn handle_usage(&mut self, chunk: &Value, events: &mut Vec<Result<ApiStreamEvent, ApiError>>) {
        if self.usage_emitted {
            return;
        }
        let Some(usage) = chunk.get("usage") else {
            return;
        };
        let input = usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(|v| v.as_u64());
        let output = usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(|v| v.as_u64());
        if input.is_none() && output.is_none() {
            return;
        }
        self.usage_emitted = true;
        events.push(Ok(ApiStreamEvent::MessageDelta {
            delta: json!({}),
            usage: json!({
                "input_tokens": input.unwrap_or(0),
                "output_tokens": output.unwrap_or(0),
            }),
        }));
    }

    /// Emit message_start from the first chunk (id and model only). Usage is
    /// delivered separately by `handle_usage` — it is never present in the
    /// first chunk (issue #437).
    fn handle_message_start(
        &mut self,
        chunk: &Value,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        self.sent_message_start = true;
        events.push(Ok(ApiStreamEvent::MessageStart {
            message: json!({
                "id": chunk.get("id").cloned().unwrap_or(Value::Null),
                "model": chunk.get("model").cloned().unwrap_or(Value::Null),
                "usage": {"input_tokens": 0, "output_tokens": 0},
            }),
        }));
    }

    /// Handle a text content delta: open/close blocks as needed, emit text_delta.
    fn handle_text_delta(
        &mut self,
        delta: &Value,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        // Text content
        if let Some(content) = delta.get("content").and_then(|c| c.as_str()) {
            if !content.is_empty() {
                // If we were in thinking mode, close thinking block first
                if self.in_thinking {
                    events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
                    self.in_thinking = false;
                    self.content_index = 1;
                }
                // Emit content_block_start on first text
                if !self.text_started && self.tool_call_states.is_empty() {
                    events.push(Ok(ApiStreamEvent::ContentBlockStart {
                        index: self.content_index,
                        content_block: json!({"type": "text", "text": ""}),
                    }));
                    self.text_started = true;
                    self.text_block_index = self.content_index;
                    self.content_index += 1;
                }
                events.push(Ok(ApiStreamEvent::ContentBlockDelta {
                    index: self.text_block_index,
                    delta: json!({"type": "text_delta", "text": content}),
                }));
            }
        }
    }

    /// Emit one thinking delta, opening the thinking block on first use.
    fn push_reasoning_delta(
        &mut self,
        reasoning: &str,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        if reasoning.is_empty() {
            return;
        }
        if !self.in_thinking {
            events.push(Ok(ApiStreamEvent::ContentBlockStart {
                index: 0,
                content_block: json!({"type": "thinking", "thinking": ""}),
            }));
            self.in_thinking = true;
        }
        events.push(Ok(ApiStreamEvent::ContentBlockDelta {
            index: 0,
            delta: json!({"type": "thinking_delta", "thinking": reasoning}),
        }));
    }

    /// Handle reasoning deltas across OpenAI-compatible dialects:
    /// DeepSeek's `reasoning_content`, OpenRouter's plaintext `reasoning`,
    /// and OpenRouter's structured `reasoning_details` (`reasoning.text` /
    /// `reasoning.summary` entries; encrypted entries have no readable
    /// text and are skipped).
    fn handle_reasoning_delta(
        &mut self,
        delta: &Value,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        if let Some(reasoning) = delta
            .get("reasoning_content")
            .and_then(|c| c.as_str())
            .or_else(|| delta.get("reasoning").and_then(|c| c.as_str()))
        {
            self.push_reasoning_delta(reasoning, events);
        }
        if let Some(details) = delta.get("reasoning_details").and_then(|d| d.as_array()) {
            for detail in details {
                let text = detail
                    .get("text")
                    .and_then(|t| t.as_str())
                    .or_else(|| detail.get("summary").and_then(|s| s.as_str()))
                    .unwrap_or("");
                self.push_reasoning_delta(text, events);
            }
        }
    }

    /// Handle streamed tool-call deltas: maintain tool call state, emit
    /// block start/stop transitions and input_json_delta events.
    fn handle_tool_call_deltas(
        &mut self,
        delta: &Value,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        // Tool calls
        if let Some(tool_calls) = delta.get("tool_calls").and_then(|tc| tc.as_array()) {
            for tc in tool_calls {
                let tc_index = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                let tc_id = tc
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let func = &tc["function"];
                let name = func
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args_chunk = func.get("arguments").and_then(|v| v.as_str()).unwrap_or("");

                // Ensure we have a state for this tool call
                while self.tool_call_states.len() <= tc_index {
                    let idx = self.content_index + self.tool_call_states.len() as u32;
                    self.tool_call_states.push(ToolCallState {
                        index: idx,
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                        started: false,
                    });
                }

                let state = &mut self.tool_call_states[tc_index];
                if !tc_id.is_empty() {
                    state.id = tc_id;
                }
                if !name.is_empty() {
                    state.name = name;
                }
                state.arguments.push_str(args_chunk);

                // Emit content_block_start on first chunk for this tool call
                if !state.started {
                    // Close thinking block if open
                    if self.in_thinking {
                        events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
                        self.in_thinking = false;
                    }
                    // Close text block if open
                    if self.text_started && tc_index == 0 {
                        events.push(Ok(ApiStreamEvent::ContentBlockStop {
                            index: self.text_block_index,
                        }));
                        self.text_started = false;
                    } else if self.content_index == 1 && tc_index == 0 {
                        events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
                    }
                    state.started = true;
                    events.push(Ok(ApiStreamEvent::ContentBlockStart {
                        index: state.index,
                        content_block: json!({
                            "type": "tool_use",
                            "id": state.id,
                            "name": state.name,
                            "input": {},
                        }),
                    }));
                }

                // Emit argument delta
                if !args_chunk.is_empty() {
                    events.push(Ok(ApiStreamEvent::ContentBlockDelta {
                        index: state.index,
                        delta: json!({"type": "input_json_delta", "partial_json": args_chunk}),
                    }));
                }
            }
        }
    }

    /// Handle a finish_reason: close open blocks and emit the final
    /// message_delta with stop reason and usage totals.
    fn handle_finish_reason(
        &mut self,
        finish_reason: Option<&str>,
        events: &mut Vec<Result<ApiStreamEvent, ApiError>>,
    ) {
        // Finish reason
        if let Some(reason) = finish_reason {
            self.finish_reason_seen = true;
            // Close open thinking block
            if self.in_thinking {
                events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
                self.in_thinking = false;
            }
            // Close open text block
            if self.text_started {
                events.push(Ok(ApiStreamEvent::ContentBlockStop {
                    index: self.text_block_index,
                }));
                self.text_started = false;
            } else if self.content_index == 1 && self.tool_call_states.is_empty() {
                events.push(Ok(ApiStreamEvent::ContentBlockStop { index: 0 }));
            }

            let stop_reason = match reason {
                "stop" => "end_turn",
                "tool_calls" => "tool_use",
                "length" => "max_tokens",
                "content_filter" => "end_turn",
                other => other,
            };

            // Usage is emitted once by `handle_usage`; keep this delta's
            // usage zeroed so a chunk carrying both a finish reason and usage
            // is not counted twice (issue #437).
            events.push(Ok(ApiStreamEvent::MessageDelta {
                delta: json!({"stop_reason": stop_reason}),
                usage: json!({"input_tokens": 0, "output_tokens": 0}),
            }));
        }
    }
}

impl Stream for OpenAiSseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Drain queued events even after `[DONE]` set `finished`: parallel
        // tool calls park their remaining ContentBlockStop events here, and
        // returning None early drops every tool call after the first
        // (issue #437).
        if self.finished && self.pending_events.is_empty() {
            return Poll::Ready(None);
        }

        loop {
            if let Some(event) = self.parse_next_sse() {
                return Poll::Ready(Some(event));
            }

            // Bind first so the borrow of `self.inner` ends before the arms
            // need to borrow the rest of `self`.
            let next = Pin::new(&mut self.inner).poll_next(cx);
            match next {
                Poll::Ready(Some(Ok(chunk))) => {
                    // Carry incomplete UTF-8 across chunk boundaries instead
                    // of lossy-decoding each chunk independently (issue #437).
                    let mut bytes = std::mem::take(&mut self.pending_bytes);
                    bytes.extend_from_slice(&chunk);
                    match std::str::from_utf8(&bytes) {
                        Ok(text) => self.buffer.push_str(text),
                        Err(e) => {
                            let valid = e.valid_up_to();
                            if valid > 0 {
                                if let Ok(text) = std::str::from_utf8(&bytes[..valid]) {
                                    self.buffer.push_str(text);
                                }
                            }
                            if let Some(bad_len) = e.error_len() {
                                self.pending_bytes = bytes[valid + bad_len..].to_vec();
                            } else {
                                self.pending_bytes = bytes[valid..].to_vec();
                            }
                        }
                    }
                    if self.buffer.len() > MAX_SSE_FRAME_BYTES {
                        self.buffer.clear();
                        self.pending_bytes.clear();
                        self.finished = true;
                        return Poll::Ready(Some(Err(ApiError::ParseError(format!(
                            "SSE frame buffer exceeded {} bytes",
                            MAX_SSE_FRAME_BYTES
                        )))));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    let mut msg = e.to_string();
                    let mut source: &dyn std::error::Error = &e;
                    while let Some(cause) = source.source() {
                        msg.push_str(&format!(" → {}", cause));
                        source = cause;
                    }
                    if msg.contains("decoding") || msg.contains("h2") || msg.contains("protocol") {
                        msg.push_str("\n  hint: if using a third-party gateway, try setting KERVAN_HTTP1_ONLY=1");
                    }
                    return Poll::Ready(Some(Err(ApiError::NetworkError(msg))));
                }
                Poll::Ready(None) => {
                    if !self.finished {
                        // Upstream EOF (issue #560). Close open blocks so
                        // buffered deltas are not lost. A stream that already
                        // reported a non-null `finish_reason` is complete even
                        // when the provider omits `[DONE]`, so synthesize the
                        // terminal stop there. A bare EOF with no finish
                        // reason stays unterminated, which is the signal the
                        // ingest loop uses to retry a truncated answer.
                        let mut closing = Vec::new();
                        self.close_open_blocks(&mut closing);
                        if self.finish_reason_seen {
                            closing.push(Ok(ApiStreamEvent::MessageStop));
                        }
                        self.finished = true;
                        self.pending_events.extend(closing);
                    }
                    if self.pending_events.is_empty() {
                        return Poll::Ready(None);
                    }
                    // Otherwise loop back and drain the queued events.
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl OpenAiSseStream {
    fn parse_next_sse(&mut self) -> Option<Result<ApiStreamEvent, ApiError>> {
        // Return pending events first.
        if !self.pending_events.is_empty() {
            return Some(self.pending_events.remove(0));
        }

        // SSE frames may be separated by `\n\n`, `\r\n\r\n` or `\r\r`.
        loop {
            let (end, sep_len) = find_sse_separator(&self.buffer)?;
            let chunk = self.buffer[..end].to_string();
            self.buffer = self.buffer[end + sep_len..].to_string();

            for line in chunk.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                // `data:` with an optional single space, mirroring the
                // Anthropic client (issue #437).
                if let Some(rest) = line.strip_prefix("data:") {
                    let data = rest.strip_prefix(' ').unwrap_or(rest).trim();
                    if data.is_empty() {
                        continue;
                    }

                    let mut translated = self.translate_chunk(data);
                    if !translated.is_empty() {
                        let first = translated.remove(0);
                        // Queue remaining events for subsequent polls.
                        self.pending_events.extend(translated);
                        return Some(first);
                    }
                }
            }
        }
    }
}

/// Locate the earliest SSE frame separator, returning (offset, separator len).
fn find_sse_separator(buffer: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in ["\r\n\r\n", "\n\n", "\r\r"] {
        if let Some(pos) = buffer.find(sep) {
            if best.is_none_or(|(p, _)| pos < p) {
                best = Some((pos, sep.len()));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_openai_client_new() {
        let config = ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some("https://api.openai.com".to_string()),
            max_retries: Some(3),
            api_path: None,
        };
        let client = OpenAiClient::new(config);
        assert_eq!(client.api_key, "test-key");
        assert_eq!(client.base_url, "https://api.openai.com");
    }

    #[test]
    fn opencode_endpoint_sends_session_header() {
        let client = OpenAiClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some("https://opencode.ai/inference/go/openai/v1".to_string()),
            max_retries: None,
            api_path: None,
        });
        let headers = client.session_headers(Some("conv-42"));
        assert_eq!(headers.get("x-opencode-session").unwrap(), "conv-42");
        // Auxiliary calls with no conversation still get a routable id.
        assert!(client
            .session_headers(None)
            .get("x-opencode-session")
            .is_some());
    }

    #[test]
    fn other_endpoints_get_no_session_header() {
        let client = OpenAiClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some("https://api.z.ai/api/coding/paas/v4".to_string()),
            max_retries: None,
            api_path: None,
        });
        assert!(client
            .session_headers(Some("conv-42"))
            .get("x-opencode-session")
            .is_none());
    }

    #[test]
    fn content_chunk_without_role_translates_to_text_delta() {
        let mut stream = OpenAiSseStream::new(futures::stream::empty());
        let data = r#"{"choices":[{"delta":{"content":"chunk 0 "},"finish_reason":null,"index":0}],"created":0,"id":"mock","model":"mock","object":"chat.completion.chunk"}"#;
        let events = stream.translate_chunk(data);
        assert_eq!(events.len(), 3);
        assert!(matches!(
            &events[1],
            Ok(ApiStreamEvent::ContentBlockStart { content_block, .. })
                if content_block["type"] == "text"
        ));
        assert!(matches!(
            &events[2],
            Ok(ApiStreamEvent::ContentBlockDelta { delta, .. })
                if delta["text"] == "chunk 0 "
        ));
    }

    fn collect_events(chunks: Vec<Vec<u8>>) -> Vec<ApiStreamEvent> {
        use futures::StreamExt;
        let items: Vec<Result<Bytes, reqwest::Error>> =
            chunks.into_iter().map(|c| Ok(Bytes::from(c))).collect();
        let stream = OpenAiSseStream::new(futures::stream::iter(items));
        futures::executor::block_on(async move {
            let mut s = stream;
            let mut out = Vec::new();
            while let Some(ev) = s.next().await {
                if let Ok(e) = ev {
                    out.push(e);
                }
            }
            out
        })
    }

    /// Regression (issue #437): a final chunk with empty `choices` and a
    /// top-level `usage` must produce a usage-carrying event, and only once.
    #[test]
    fn top_level_usage_is_emitted_without_choices() {
        let mut stream = OpenAiSseStream::new(futures::stream::empty());
        let events = stream.translate_chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#,
        );
        let usage = events
            .iter()
            .find_map(|e| match e {
                Ok(ApiStreamEvent::MessageDelta { usage, .. }) => Some(usage),
                _ => None,
            })
            .expect("usage event");
        assert_eq!(usage["input_tokens"], 11);
        assert_eq!(usage["output_tokens"], 7);

        // A second usage chunk must not emit a second usage event.
        let more = stream.translate_chunk(
            r#"{"choices":[],"usage":{"prompt_tokens":99,"completion_tokens":99}}"#,
        );
        assert!(
            more.iter()
                .all(|e| !matches!(e, Ok(ApiStreamEvent::MessageDelta { .. }))),
            "usage must not be double counted"
        );
    }

    /// Regression (issue #437): a chunk carrying both finish_reason and usage
    /// must not count the usage twice (finish-reason delta stays zeroed).
    #[test]
    fn finish_reason_and_usage_are_not_double_counted() {
        let mut stream = OpenAiSseStream::new(futures::stream::empty());
        let events = stream.translate_chunk(
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":3}}"#,
        );
        let inputs: Vec<u64> = events
            .iter()
            .filter_map(|e| match e {
                Ok(ApiStreamEvent::MessageDelta { usage, .. }) => {
                    Some(usage["input_tokens"].as_u64().unwrap_or(0))
                }
                _ => None,
            })
            .collect();
        assert_eq!(inputs.iter().sum::<u64>(), 5, "input tokens counted twice");
    }

    /// Regression (issue #437): every parallel tool call must reach the
    /// consumer, even though `parse_next_sse` parks all but the first event.
    #[test]
    fn parallel_tool_calls_survive_pending_drain() {
        let frames = vec![
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"a","arguments":""}}]},"finish_reason":null}]}"#.to_string() + "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","function":{"name":"b","arguments":""}}]},"finish_reason":"tool_calls"}]}"#.to_string() + "\n\n",
            "data: [DONE]\n\n".to_string(),
        ];
        let events = collect_events(frames.into_iter().map(|f| f.into_bytes()).collect());
        let stops = events
            .iter()
            .filter(|e| matches!(e, ApiStreamEvent::ContentBlockStop { .. }))
            .count();
        assert_eq!(stops, 2, "both tool calls must emit ContentBlockStop");
        assert!(events
            .iter()
            .any(|e| matches!(e, ApiStreamEvent::MessageStop)));
    }

    /// Regression (issue #437): a stream that ends without `[DONE]` still
    /// closes its open tool and text blocks. A non-null `finish_reason` makes
    /// the answer complete, so EOF must synthesize the terminal MessageStop
    /// even when the provider omits `[DONE]` (issue #560).
    #[test]
    fn finish_reason_then_eof_synthesizes_message_stop() {
        let frames = vec![
            r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#.to_string() + "\n\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"t","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#.to_string() + "\n\n",
        ];
        let events = collect_events(frames.into_iter().map(|f| f.into_bytes()).collect());
        let stops = events
            .iter()
            .filter(|e| matches!(e, ApiStreamEvent::ContentBlockStop { .. }))
            .count();
        assert!(
            stops >= 2,
            "text and tool blocks must both be closed, got {stops}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ApiStreamEvent::MessageStop)),
            "a non-null finish_reason is terminal (issue #560)"
        );
    }

    /// Issue #560: a provider that closes after content with no
    /// `finish_reason` and no `[DONE]` is genuinely truncated — its absence
    /// of MessageStop is what makes the ingest loop retry.
    #[test]
    fn bare_eof_without_finish_reason_is_not_terminal() {
        let frames = vec![
            r#"data: {"choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#.to_string()
                + "\n\n",
        ];
        let events = collect_events(frames.into_iter().map(|f| f.into_bytes()).collect());
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ApiStreamEvent::MessageStop)),
            "bare EOF must not synthesize a terminal MessageStop (issue #560)"
        );
    }

    /// Regression (issue #437): `\n\n`, `\r\n\r\n` and `\r\r` separators all
    /// parse, and `data:` works with or without a following space.
    #[test]
    fn sse_framing_variants_parse() {
        let frames = vec![
            r#"data: {"choices":[{"delta":{"content":"a"},"finish_reason":null}]}"#.to_string()
                + "\n\n",
            r#"data:{"choices":[{"delta":{"content":"b"},"finish_reason":null}]}"#.to_string()
                + "\r\n\r\n",
            "data: [DONE]\r\r".to_string(),
        ];
        let events = collect_events(frames.into_iter().map(|f| f.into_bytes()).collect());
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                ApiStreamEvent::ContentBlockDelta { delta, .. } => delta["text"].as_str(),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["a", "b"]);
    }

    /// Regression (issue #437): a 2-byte and a 4-byte character split across
    /// `Bytes` boundaries must be reassembled, not replaced with U+FFFD.
    #[test]
    fn split_multibyte_chars_are_preserved() {
        let frame =
            "data: {\"choices\":[{\"delta\":{\"content\":\"é😀\"},\"finish_reason\":null}]}\n\n"
                .to_string();
        let e_idx = frame.find("é").expect("é present");
        let emoji_idx = frame.find("😀").expect("emoji present");
        let b = frame.as_bytes();
        let chunks = vec![
            b[..e_idx + 1].to_vec(),              // split inside the 2-byte é
            b[e_idx + 1..emoji_idx + 2].to_vec(), // split inside the 4-byte emoji
            b[emoji_idx + 2..].to_vec(),
        ];
        let events = collect_events(chunks);
        let text = events
            .iter()
            .find_map(|e| match e {
                ApiStreamEvent::ContentBlockDelta { delta, .. } => delta["text"].as_str(),
                _ => None,
            })
            .expect("text delta");
        assert_eq!(text, "é😀");
        assert!(!text.contains('\u{FFFD}'));
    }

    fn dialect_client(base_url: &str) -> OpenAiClient {
        OpenAiClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url.to_string()),
            max_retries: None,
            api_path: None,
        })
    }

    fn sample_request(model: &str) -> CreateMessageRequest {
        CreateMessageRequest {
            model: model.to_string(),
            messages: vec![json!({"role": "user", "content": "hi"})],
            system: Some(vec![json!({"type": "text", "text": "be helpful"})]),
            tools: None,
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: None,
        }
    }

    #[test]
    fn reasoning_model_uses_completion_tokens_and_developer_role() {
        let client = dialect_client("https://api.openai.com");
        let body = client.convert_request(&sample_request("o3-mini"));
        assert_eq!(body["max_completion_tokens"], 4096);
        assert!(body.get("max_tokens").is_none());
        assert_eq!(body["messages"][0]["role"], "developer");
    }

    #[test]
    fn regular_model_keeps_max_tokens_and_system_role() {
        let client = dialect_client("https://api.openai.com");
        let body = client.convert_request(&sample_request("gpt-4o"));
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("max_completion_tokens").is_none());
        assert_eq!(body["messages"][0]["role"], "system");
    }

    #[test]
    fn thinking_budget_maps_to_reasoning_effort_for_openai_reasoning_models() {
        let client = dialect_client("https://api.openai.com");
        let mut req = sample_request("o3-mini");
        req.thinking = Some(json!({"type": "enabled", "budget_tokens": 10240}));
        let body = client.convert_request(&req);
        assert_eq!(body["reasoning_effort"], "high");
    }

    #[test]
    fn thinking_budget_maps_to_reasoning_max_tokens_for_openrouter() {
        let client = dialect_client("https://openrouter.ai/api/v1");
        let mut req = sample_request("anthropic/claude-sonnet-4.5");
        req.thinking = Some(json!({"type": "enabled", "budget_tokens": 2048}));
        let body = client.convert_request(&req);
        assert_eq!(body["reasoning"]["max_tokens"], 2048);
    }

    #[test]
    fn tool_only_assistant_turn_gets_single_space_content() {
        let content = json!([
            {"type": "tool_use", "id": "c1", "name": "Grep", "input": {"pattern": "x"}}
        ]);
        let msgs = OpenAiClient::convert_assistant_message(&content, "gpt-4o", false);
        assert_eq!(msgs[0]["content"], " ");
        assert_eq!(msgs[0]["tool_calls"][0]["function"]["name"], "Grep");
    }

    #[test]
    fn empty_reasoning_content_is_deepseek_only() {
        let content = json!([{"type": "text", "text": "done"}]);
        let plain = OpenAiClient::convert_assistant_message(&content, "gpt-4o", false);
        assert!(plain[0].get("reasoning_content").is_none());
        let deepseek =
            OpenAiClient::convert_assistant_message(&content, "deepseek/deepseek-chat", false);
        assert_eq!(deepseek[0]["reasoning_content"], "");
    }

    #[test]
    fn openrouter_replays_reasoning_as_plaintext_field() {
        let content = json!([
            {"type": "thinking", "thinking": "weighing options"},
            {"type": "text", "text": "done"}
        ]);
        let msgs =
            OpenAiClient::convert_assistant_message(&content, "anthropic/claude-sonnet-4.5", true);
        assert_eq!(msgs[0]["reasoning"], "weighing options");
        assert!(msgs[0].get("reasoning_content").is_none());
    }

    #[test]
    fn tool_result_error_is_marked_in_band_for_openai_role() {
        let content = json!([
            {"type": "tool_result", "tool_use_id": "c1", "content": "Validation error: bad input", "is_error": true}
        ]);
        let msgs = OpenAiClient::convert_user_message(&content);
        assert_eq!(msgs[0]["role"], "tool");
        assert!(msgs[0]["content"]
            .as_str()
            .unwrap()
            .starts_with("[Tool execution failed]"));
    }

    #[test]
    fn openrouter_reasoning_deltas_become_thinking() {
        let mut stream = OpenAiSseStream::new(futures::stream::empty());
        let events = stream.translate_chunk(
            r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"step by step"}]},"finish_reason":null}]}"#,
        );
        assert!(events.iter().any(|e| matches!(
            e,
            Ok(ApiStreamEvent::ContentBlockDelta { delta, .. }) if delta["thinking"] == "step by step"
        )));
    }

    #[test]
    fn mid_stream_provider_error_surfaces_as_error_event() {
        let mut stream = OpenAiSseStream::new(futures::stream::empty());
        let events = stream.translate_chunk(
            r#"{"error":{"message":"upstream exploded","code":502},"choices":[]}"#,
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, Err(ApiError::HttpError { status: 502, .. }))));
    }
}
