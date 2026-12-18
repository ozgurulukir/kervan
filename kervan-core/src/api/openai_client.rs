/// OpenAI-compatible API client.
///
/// Translates Kervan's Anthropic-format requests into OpenAI chat completion
/// requests, and translates OpenAI SSE responses back into ApiStreamEvent
/// so that QueryEngine works without changes.
use bytes::Bytes;
use futures::stream::Stream;
use serde_json::Value;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::error_scrub::{log_retry_after, scrub_error_body};
use super::protocol::{ApiClientConfig, ApiError, ApiStreamEvent, CreateMessageRequest};
use crate::mesh::wire_scrubber::WireScrubber;

mod normalize;
mod turn_builder;

use normalize::{emit_normalized, NormalizedEvent, Normalizer};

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

/// Readable text of one OpenRouter `reasoning_details` entry: the `text`
/// of a `reasoning.text` entry, or the summary of a `reasoning.summary`
/// entry — a plain string, or the Responses-shaped array of
/// `{type: "summary_text", text}` parts. Encrypted entries have neither
/// and yield an empty string.
fn detail_text(detail: &Value) -> String {
    if let Some(text) = detail.get("text").and_then(|t| t.as_str()) {
        return text.to_string();
    }
    match detail.get("summary") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.as_str().map(|s| s.to_string()).or_else(|| {
                    part.get("text")
                        .and_then(|t| t.as_str())
                        .map(|s| s.to_string())
                })
            })
            .collect(),
        _ => String::new(),
    }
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
    /// Installed by the daemon from `config.wire_secret_values()` so provider
    /// error bodies cannot carry configured exact secrets into `ApiError`
    /// (#1220). Default has no exact secrets, only credential patterns.
    scrubber: WireScrubber,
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
            scrubber: WireScrubber::default(),
        }
    }

    /// Install the daemon's configured scrubber before the client is shared.
    pub fn with_scrubber(mut self, scrubber: WireScrubber) -> Self {
        self.scrubber = scrubber;
        self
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

    /// Send a streaming chat completion request and return an ApiStreamEvent stream.
    /// Translates OpenAI SSE format to Anthropic ApiStreamEvent format.
    pub async fn create_message_stream(
        &self,
        request: CreateMessageRequest,
    ) -> Result<OpenAiSseStream, ApiError> {
        let turn = turn_builder::OpenAiTurn::new(
            &request.model,
            self.is_openrouter,
            request.thinking.as_ref(),
        );
        let body = turn.build(&request);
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
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let raw = response.text().await.unwrap_or_default();
            let message = scrub_error_body(&self.scrubber, &raw);
            log_retry_after(&self.scrubber, retry_after.as_deref());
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
/// Byte framing lives here; chunk semantics live in
/// `normalize::Normalizer`, whose normalized events are mapped to
/// `ApiStreamEvent` by `normalize::emit_normalized` at this boundary.
pub struct OpenAiSseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    normalizer: Normalizer,
    finished: bool,
    pending_events: Vec<Result<ApiStreamEvent, ApiError>>,
    /// Incomplete UTF-8 bytes carried across `Bytes` chunk boundaries.
    pending_bytes: Vec<u8>,
}

impl OpenAiSseStream {
    pub(crate) fn new(
        stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(stream),
            buffer: String::new(),
            normalizer: Normalizer::new(),
            finished: false,
            pending_events: Vec::new(),
            pending_bytes: Vec::new(),
        }
    }

    /// Parse one OpenAI SSE chunk: normalize it, then emit boundary
    /// events. The normalizer's terminal flag (`[DONE]` / provider
    /// error) mirrors onto `finished` exactly as the former inline
    /// handlers set it.
    fn translate_chunk(&mut self, data: &str) -> Vec<Result<ApiStreamEvent, ApiError>> {
        let events = self.normalizer.normalize_chunk(data);
        if self.normalizer.finished {
            self.finished = true;
        }
        events.into_iter().map(emit_normalized).collect()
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
                        let mut closing = self.normalizer.close_open_blocks();
                        if self.normalizer.finish_reason_seen {
                            closing.push(NormalizedEvent::MessageStop);
                        }
                        self.finished = true;
                        self.pending_events
                            .extend(closing.into_iter().map(emit_normalized));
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
mod tests;
