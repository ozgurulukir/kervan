use bytes::Bytes;
use futures::stream::Stream;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::task::{Context, Poll};

// --- Configuration ---

/// Configuration for creating an AnthropicClient.
pub struct ApiClientConfig {
    pub api_key: String,
    pub base_url: Option<String>,
    pub max_retries: Option<u32>,
    /// Optional: override the API path after the base URL.
    /// - `None` (default): auto-detect (smart URL construction)
    /// - `Some("")`: use base_url as the full endpoint, no path appended
    /// - `Some("/custom/path")`: append this exact path to base_url
    pub api_path: Option<String>,
}

/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (#525).
const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// The Anthropic API client for streaming message creation.
pub struct AnthropicClient {
    http_client: reqwest::Client,
    api_key: String,
    base_url: String,
    max_retries: u32,
    api_path: Option<String>,
    /// True when the endpoint requires `x-opencode-session`.
    requires_session_header: bool,
    /// Client-stable id used when a request carries no session id.
    session_header_fallback: String,
}

// --- Request types ---

/// Request body for the Anthropic Messages API.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateMessageRequest {
    pub model: String,
    pub messages: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<serde_json::Value>>,
    pub max_tokens: u32,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    /// Conversation id for provider routing affinity (currently sent as
    /// `x-opencode-session` to the OpenCode gateway). Never serialized into
    /// the request body.
    #[serde(skip)]
    pub session_id: Option<String>,
}

impl CreateMessageRequest {
    /// Build a cache-safe compaction request that shares the same system prompt,
    /// tools, and conversation history as the main dialogue, appending only a
    /// summarisation instruction as the final user message.
    ///
    /// This ensures the compaction API call reuses the cached prefix from the
    /// main conversation, adding cost only for the final summarisation message.
    pub fn for_cache_safe_compaction(
        main_request: &CreateMessageRequest,
        old_messages: &[serde_json::Value],
        summary_instruction: &str,
    ) -> Self {
        let mut messages = old_messages.to_vec();
        messages.push(serde_json::json!({
            "role": "user",
            "content": summary_instruction,
        }));

        Self {
            model: main_request.model.clone(),
            messages,
            system: main_request.system.clone(),
            tools: main_request.tools.clone(),
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: main_request.session_id.clone(),
        }
    }
}

// --- SSE stream event types ---

/// SSE stream events from the Anthropic API.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ApiStreamEvent {
    #[serde(rename = "message_start")]
    MessageStart { message: serde_json::Value },
    #[serde(rename = "content_block_start")]
    ContentBlockStart {
        index: u32,
        content_block: serde_json::Value,
    },
    #[serde(rename = "content_block_delta")]
    ContentBlockDelta {
        index: u32,
        delta: serde_json::Value,
    },
    #[serde(rename = "content_block_stop")]
    ContentBlockStop { index: u32 },
    #[serde(rename = "message_delta")]
    MessageDelta {
        delta: serde_json::Value,
        usage: serde_json::Value,
    },
    #[serde(rename = "message_stop")]
    MessageStop,
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "error")]
    Error { error: ApiErrorDetail },
}

/// Detail of an API error returned in the SSE stream.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiErrorDetail {
    #[serde(rename = "type")]
    pub error_type: String,
    pub message: String,
}

// --- Error types ---

/// Errors that can occur when communicating with the Anthropic API.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("HTTP error: status {status}, message: {message}")]
    HttpError { status: u16, message: String },
    #[error("Network error: {0}")]
    NetworkError(String),
    #[error("Parse error: {0}")]
    ParseError(String),
    #[error("Rate limited (429)")]
    RateLimited,
    #[error("Server error ({status})")]
    ServerError { status: u16 },
    #[error("Auth error (401)")]
    AuthError,
    #[error("Bad request (400): {message}")]
    BadRequest { message: String },
}

impl ApiError {
    /// Returns true if this error is retryable (rate limited or server error).
    pub fn is_retryable(&self) -> bool {
        matches!(self, ApiError::RateLimited | ApiError::ServerError { .. })
    }

    /// Returns true if this is an authentication error.
    pub fn is_auth_error(&self) -> bool {
        matches!(self, ApiError::AuthError)
    }
}

// --- SSE Stream wrapper ---

/// An async stream that parses SSE events from a reqwest response body.
pub struct SseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    /// Holds incomplete UTF-8 bytes from the previous chunk boundary.
    pending_bytes: Vec<u8>,
}

impl SseStream {
    /// Crate-visible so engine tests can ingest a captured SSE sequence
    /// without a live connection (e.g. the usage accounting test, #640).
    pub(crate) fn new(
        byte_stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(byte_stream),
            buffer: String::new(),
            pending_bytes: Vec::new(),
        }
    }
}

impl Stream for SseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        loop {
            // Try to extract a complete SSE event from the buffer
            if let Some(event) = parse_next_sse_event(&mut this.buffer) {
                return Poll::Ready(Some(event));
            }

            // Need more data from the byte stream
            match Pin::new(&mut this.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    // Prepend any pending incomplete bytes from the previous chunk
                    let mut bytes = std::mem::take(&mut this.pending_bytes);
                    bytes.extend_from_slice(&chunk);

                    // Try to decode as UTF-8; handle incomplete sequences at the end
                    match std::str::from_utf8(&bytes) {
                        Ok(text) => {
                            this.buffer.push_str(text);
                        }
                        Err(e) => {
                            let valid_up_to = e.valid_up_to();
                            if valid_up_to > 0 {
                                // Push the valid portion safely
                                if let Ok(valid_text) = std::str::from_utf8(&bytes[..valid_up_to]) {
                                    this.buffer.push_str(valid_text);
                                }
                            }
                            // Check if this is an incomplete sequence at the end (recoverable)
                            // vs a genuinely invalid byte in the middle (unrecoverable)
                            if e.error_len().is_none() {
                                // Incomplete sequence at end — save remaining bytes for next chunk
                                this.pending_bytes = bytes[valid_up_to..].to_vec();
                            } else {
                                // Genuinely invalid UTF-8 byte — skip the bad byte and continue
                                let bad_len = e.error_len().unwrap();
                                this.pending_bytes = bytes[valid_up_to + bad_len..].to_vec();
                            }
                        }
                    }
                    if this.buffer.len() > MAX_SSE_FRAME_BYTES {
                        this.buffer.clear();
                        this.pending_bytes.clear();
                        return Poll::Ready(Some(Err(ApiError::ParseError(format!(
                            "SSE frame buffer exceeded {} bytes",
                            MAX_SSE_FRAME_BYTES
                        )))));
                    }
                    // Loop back to try parsing again with new data
                }
                Poll::Ready(Some(Err(e))) => {
                    // Include the full error chain — reqwest's Display often hides the root cause
                    // (e.g., "error decoding response body" masks the actual hyper/h2 issue)
                    let mut msg = e.to_string();
                    let mut source: &dyn std::error::Error = &e;
                    while let Some(cause) = source.source() {
                        msg.push_str(&format!(" → {}", cause));
                        source = cause;
                    }
                    // Add diagnostic hint for common third-party gateway issues
                    if msg.contains("decoding") || msg.contains("h2") || msg.contains("protocol") {
                        msg.push_str("\n  hint: if using a third-party gateway, try setting KERVAN_HTTP1_ONLY=1");
                    }
                    return Poll::Ready(Some(Err(ApiError::NetworkError(msg))));
                }
                Poll::Ready(None) => {
                    // Stream ended
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Parse the next complete SSE event from the buffer.
/// Returns None if no complete event is available yet.
fn parse_next_sse_event(buffer: &mut String) -> Option<Result<ApiStreamEvent, ApiError>> {
    // SSE events are separated by double newlines
    let event_end = buffer.find("\n\n")?;
    let event_block = buffer[..event_end].to_string();
    // Remove the consumed event + the double newline separator
    *buffer = buffer[event_end + 2..].to_string();

    let mut data_line: Option<&str> = None;

    for line in event_block.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("event:") {
            // We skip event type lines; we rely on the "type" field in the JSON data
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.trim();
            data_line = Some(rest);
        }
    }

    let data = data_line?;

    // Handle the [DONE] sentinel
    if data == "[DONE]" {
        return None;
    }

    // Check if the JSON is an API error response (e.g. from third-party providers
    // that return {"error":{"code":"...","message":"..."}} instead of a standard
    // Anthropic SSE event). These arrive as SSE data lines but lack the "type" field.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
        if let Some(error_obj) = value.get("error") {
            let code = error_obj
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let message = error_obj
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown API error");
            return Some(Err(ApiError::BadRequest {
                message: format!("{}: {}", code, message),
            }));
        }
    }

    // Parse the JSON data into an ApiStreamEvent
    match serde_json::from_str::<ApiStreamEvent>(data) {
        Ok(event) => Some(Ok(event)),
        Err(e) => Some(Err(ApiError::ParseError(format!(
            "Failed to parse SSE event JSON: {} (data: {})",
            e, data
        )))),
    }
}

// --- Client implementation ---

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const DEFAULT_MAX_RETRIES: u32 = 3;
const API_VERSION: &str = "2023-06-01";

// Long timeouts for streaming — SSE connections can stay open for minutes.
const API_CONNECT_TIMEOUT_SECS: u64 = 30;
const API_POOL_IDLE_TIMEOUT_SECS: u64 = 600;
const API_TCP_KEEPALIVE_SECS: u64 = 30;

impl AnthropicClient {
    /// Creates a new AnthropicClient with the given configuration.
    /// The HTTP client supports HTTP/2 with automatic gzip/brotli/deflate decompression.
    /// Set KERVAN_HTTP1_ONLY=1 to force HTTP/1.1 (for third-party gateways with HTTP/2 issues).
    pub fn new(config: ApiClientConfig) -> Self {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(API_CONNECT_TIMEOUT_SECS))
            .pool_idle_timeout(std::time::Duration::from_secs(API_POOL_IDLE_TIMEOUT_SECS))
            .tcp_keepalive(std::time::Duration::from_secs(API_TCP_KEEPALIVE_SECS))
            // Explicitly request identity encoding headers — decompression is automatic
            // via the gzip/brotli/deflate features
            .user_agent("kervan/1.0.0");

        // Allow forcing HTTP/1.1 via env var for third-party gateways with HTTP/2 issues
        if crate::config::is_http1_only_env() {
            builder = builder.http1_only();
        }

        let http_client = builder.build().expect("Failed to build HTTP client");

        let base_url = config
            .base_url
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        Self {
            http_client,
            api_key: config.api_key,
            requires_session_header: super::is_opencode_endpoint(&base_url),
            session_header_fallback: uuid::Uuid::new_v4().to_string(),
            base_url,
            max_retries: config.max_retries.unwrap_or(DEFAULT_MAX_RETRIES),
            api_path: config.api_path,
        }
    }

    /// Returns the configured max retries.
    pub fn max_retries(&self) -> u32 {
        self.max_retries
    }

    /// Pre-warm the TLS connection pool by sending a lightweight request.
    /// The response is discarded — this just ensures the TCP + TLS + HTTP/2
    /// handshake is done before the first real API call, saving 100-300ms.
    pub async fn prewarm(&self) {
        // Determine the URL to prewarm (same logic as create_message_stream)
        let url = match &self.api_path {
            Some(p) if p.is_empty() => self.base_url.clone(),
            Some(p) => format!("{}{}", self.base_url, p),
            None => {
                if self.base_url.contains("/v1/messages") || self.base_url.contains("/v1/chat") {
                    self.base_url.clone()
                } else if self.base_url.ends_with("/v1") {
                    format!("{}/messages", self.base_url)
                } else {
                    format!("{}/v1/messages", self.base_url)
                }
            }
        };

        match self
            .http_client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .headers(self.session_headers(None))
            .body("{}")
            .send()
            .await
        {
            Ok(_) => crate::log_lifecycle!(info, "API connection pre-warmed (Anthropic)"),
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

    /// Sends a streaming message creation request and returns an async stream of SSE events.
    pub async fn create_message_stream(
        &self,
        request: CreateMessageRequest,
    ) -> Result<SseStream, ApiError> {
        // Smart URL construction: respect explicit api_path override, or auto-detect.
        // - api_path=""        → use base_url as the full endpoint, no path appended
        // - api_path="/v2/..." → append this exact path to base_url
        // - api_path=None      → auto-detect (see below)
        let url = match &self.api_path {
            Some(p) if p.is_empty() => self.base_url.clone(),
            Some(p) => format!("{}{}", self.base_url, p),
            None => {
                // Auto-detect: complete the URL from the base_url pattern.
                // - "https://api.anthropic.com"          → append "/v1/messages"
                // - "https://api.anthropic.com/v1"       → append "/messages"
                // - "https://api.anthropic.com/v1/messages" → use as-is
                // - "https://third-party.com/v1"         → append "/messages"
                if self.base_url.contains("/v1/messages") || self.base_url.contains("/v1/chat") {
                    self.base_url.clone()
                } else if self.base_url.ends_with("/v1") {
                    format!("{}/messages", self.base_url)
                } else {
                    format!("{}/v1/messages", self.base_url)
                }
            }
        };

        // Opt-in diagnostics only: the endpoint URL is configuration-derived
        // and must not reach stderr during normal operation.
        if super::debug_logging_enabled() {
            crate::log_lifecycle!(info, "[DEBUG] API call URL: {}", url);
            crate::log_lifecycle!(
                info,
                "[DEBUG] base_url={}, api_path={:?}",
                self.base_url,
                self.api_path
            );
        }

        let response = self
            .http_client
            .post(&url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .headers(self.session_headers(request.session_id.as_deref()))
            .json(&request)
            .send()
            .await
            .map_err(|e| ApiError::NetworkError(e.to_string()))?;

        let status = response.status().as_u16();

        if !response.status().is_success() {
            let message = response
                .text()
                .await
                .unwrap_or_else(|_| "Failed to read error body".to_string());

            return Err(match status {
                401 => ApiError::AuthError,
                429 => ApiError::RateLimited,
                400 => ApiError::BadRequest { message },
                500..=599 => ApiError::ServerError { status },
                _ => ApiError::HttpError { status, message },
            });
        }

        let byte_stream = response.bytes_stream();
        Ok(SseStream::new(byte_stream))
    }
}

// --- Convenience functions ---

/// Returns true if the given error is retryable.
pub fn is_retryable(error: &ApiError) -> bool {
    error.is_retryable()
}

/// Returns true if the given error is an auth error.
pub fn is_auth_error(error: &ApiError) -> bool {
    error.is_auth_error()
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- ApiStreamEvent deserialization tests ---

    #[test]
    fn test_deserialize_message_start() {
        let json = r#"{"type":"message_start","message":{"id":"msg_123","role":"assistant"}}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::MessageStart { message } => {
                assert_eq!(message["id"], "msg_123");
                assert_eq!(message["role"], "assistant");
            }
            _ => panic!("Expected MessageStart"),
        }
    }

    #[test]
    fn test_deserialize_content_block_start() {
        let json =
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::ContentBlockStart {
                index,
                content_block,
            } => {
                assert_eq!(index, 0);
                assert_eq!(content_block["type"], "text");
            }
            _ => panic!("Expected ContentBlockStart"),
        }
    }

    #[test]
    fn test_deserialize_content_block_delta() {
        let json = r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::ContentBlockDelta { index, delta } => {
                assert_eq!(index, 0);
                assert_eq!(delta["text"], "Hello");
            }
            _ => panic!("Expected ContentBlockDelta"),
        }
    }

    #[test]
    fn test_deserialize_content_block_stop() {
        let json = r#"{"type":"content_block_stop","index":0}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::ContentBlockStop { index } => {
                assert_eq!(index, 0);
            }
            _ => panic!("Expected ContentBlockStop"),
        }
    }

    #[test]
    fn test_deserialize_message_delta() {
        let json = r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::MessageDelta { delta, usage } => {
                assert_eq!(delta["stop_reason"], "end_turn");
                assert_eq!(usage["output_tokens"], 15);
            }
            _ => panic!("Expected MessageDelta"),
        }
    }

    #[test]
    fn test_deserialize_message_stop() {
        let json = r#"{"type":"message_stop"}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        assert!(matches!(event, ApiStreamEvent::MessageStop));
    }

    #[test]
    fn test_deserialize_ping() {
        let json = r#"{"type":"ping"}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        assert!(matches!(event, ApiStreamEvent::Ping));
    }

    #[test]
    fn test_deserialize_error_event() {
        let json = r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
        match event {
            ApiStreamEvent::Error { error } => {
                assert_eq!(error.error_type, "overloaded_error");
                assert_eq!(error.message, "Overloaded");
            }
            _ => panic!("Expected Error"),
        }
    }

    // --- SSE parsing tests ---

    #[test]
    fn test_parse_sse_event_basic() {
        let mut buffer = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\"}}\n\n".to_string();
        let result = parse_next_sse_event(&mut buffer);
        assert!(result.is_some());
        let event = result.unwrap().unwrap();
        match event {
            ApiStreamEvent::MessageStart { message } => {
                assert_eq!(message["id"], "msg_1");
            }
            _ => panic!("Expected MessageStart"),
        }
        assert!(buffer.is_empty());
    }

    #[test]
    fn test_parse_sse_event_data_only() {
        let mut buffer = "data: {\"type\":\"ping\"}\n\n".to_string();
        let result = parse_next_sse_event(&mut buffer);
        assert!(result.is_some());
        let event = result.unwrap().unwrap();
        assert!(matches!(event, ApiStreamEvent::Ping));
    }

    #[test]
    fn test_parse_sse_event_done_sentinel() {
        let mut buffer = "data: [DONE]\n\n".to_string();
        let result = parse_next_sse_event(&mut buffer);
        assert!(result.is_none());
    }

    #[test]
    fn test_parse_sse_event_incomplete_buffer() {
        let mut buffer = "event: ping\ndata: {\"type\":\"pi".to_string();
        let result = parse_next_sse_event(&mut buffer);
        assert!(result.is_none());
        // Buffer should be unchanged
        assert_eq!(buffer, "event: ping\ndata: {\"type\":\"pi");
    }

    #[test]
    fn test_parse_sse_event_multiple_events() {
        let mut buffer =
            "data: {\"type\":\"ping\"}\n\ndata: {\"type\":\"message_stop\"}\n\n".to_string();

        let first = parse_next_sse_event(&mut buffer);
        assert!(first.is_some());
        assert!(matches!(first.unwrap().unwrap(), ApiStreamEvent::Ping));

        let second = parse_next_sse_event(&mut buffer);
        assert!(second.is_some());
        assert!(matches!(
            second.unwrap().unwrap(),
            ApiStreamEvent::MessageStop
        ));

        assert!(buffer.is_empty());
    }

    #[test]
    fn test_parse_sse_event_invalid_json() {
        let mut buffer = "data: {not valid json}\n\n".to_string();
        let result = parse_next_sse_event(&mut buffer);
        assert!(result.is_some());
        let err = result.unwrap().unwrap_err();
        assert!(matches!(err, ApiError::ParseError(_)));
    }

    #[test]
    fn test_parse_sse_event_empty_lines_skipped() {
        let mut buffer = "\n\nevent: ping\n\ndata: {\"type\":\"ping\"}\n\n".to_string();
        // First double-newline produces an event block with no data line -> None
        let first = parse_next_sse_event(&mut buffer);
        assert!(first.is_none());
        // The "event: ping" block also has no data line
        let second = parse_next_sse_event(&mut buffer);
        assert!(second.is_none());
        // Now the actual data event
        let third = parse_next_sse_event(&mut buffer);
        assert!(third.is_some());
        assert!(matches!(third.unwrap().unwrap(), ApiStreamEvent::Ping));
    }

    // --- Retry classification tests ---

    #[test]
    fn test_is_retryable_rate_limited() {
        let err = ApiError::RateLimited;
        assert!(err.is_retryable());
        assert!(is_retryable(&err));
    }

    #[test]
    fn test_is_retryable_server_error() {
        let err = ApiError::ServerError { status: 500 };
        assert!(err.is_retryable());
        assert!(is_retryable(&err));

        let err = ApiError::ServerError { status: 503 };
        assert!(err.is_retryable());
    }

    #[test]
    fn test_not_retryable_auth_error() {
        let err = ApiError::AuthError;
        assert!(!err.is_retryable());
        assert!(!is_retryable(&err));
    }

    #[test]
    fn test_not_retryable_bad_request() {
        let err = ApiError::BadRequest {
            message: "invalid model".to_string(),
        };
        assert!(!err.is_retryable());
        assert!(!is_retryable(&err));
    }

    #[test]
    fn test_not_retryable_parse_error() {
        let err = ApiError::ParseError("bad json".to_string());
        assert!(!err.is_retryable());
        assert!(!is_retryable(&err));
    }

    #[test]
    fn test_not_retryable_network_error() {
        let err = ApiError::NetworkError("connection refused".to_string());
        assert!(!err.is_retryable());
        assert!(!is_retryable(&err));
    }

    #[test]
    fn test_not_retryable_http_error() {
        let err = ApiError::HttpError {
            status: 403,
            message: "Forbidden".to_string(),
        };
        assert!(!err.is_retryable());
        assert!(!is_retryable(&err));
    }

    #[test]
    fn test_is_auth_error() {
        let auth_err = ApiError::AuthError;
        assert!(auth_err.is_auth_error());
        assert!(is_auth_error(&auth_err));
    }

    #[test]
    fn test_is_not_auth_error() {
        let errors = vec![
            ApiError::HttpError {
                status: 403,
                message: "Forbidden".to_string(),
            },
            ApiError::NetworkError("timeout".to_string()),
            ApiError::ParseError("invalid json".to_string()),
            ApiError::RateLimited,
            ApiError::ServerError { status: 500 },
            ApiError::BadRequest {
                message: "bad request".to_string(),
            },
        ];

        for err in errors {
            assert!(
                !err.is_auth_error(),
                "Expected is_auth_error to be false for {:?}",
                err
            );
            assert!(
                !is_auth_error(&err),
                "Expected is_auth_error standalone helper to be false for {:?}",
                err
            );
        }
    }

    // --- Client construction tests ---

    #[test]
    fn test_client_default_config() {
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        });
        assert_eq!(client.base_url, DEFAULT_BASE_URL);
        assert_eq!(client.max_retries, DEFAULT_MAX_RETRIES);
    }

    #[test]
    fn opencode_endpoint_sends_session_header() {
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some("https://opencode.ai/inference/go/anthropic".to_string()),
            max_retries: None,
            api_path: None,
        });
        let headers = client.session_headers(Some("conv-42"));
        assert_eq!(headers.get("x-opencode-session").unwrap(), "conv-42");
        assert!(client
            .session_headers(None)
            .get("x-opencode-session")
            .is_some());
    }

    #[test]
    fn test_client_custom_config() {
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: "sk-ant-test".to_string(),
            base_url: Some("https://custom.api.com".to_string()),
            max_retries: Some(5),
            api_path: None,
        });
        assert_eq!(client.base_url, "https://custom.api.com");
        assert_eq!(client.max_retries, 5);
    }

    // --- CreateMessageRequest serialization tests ---

    #[test]
    fn test_create_message_request_serialization() {
        let request = CreateMessageRequest {
            model: "claude-sonnet-4-20250514".to_string(),
            messages: vec![serde_json::json!({"role": "user", "content": "Hello"})],
            system: None,
            tools: None,
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: None,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["model"], "claude-sonnet-4-20250514");
        assert_eq!(json["max_tokens"], 4096);
        assert_eq!(json["stream"], true);
        // Optional None fields should be absent
        assert!(json.get("system").is_none());
        assert!(json.get("tools").is_none());
        assert!(json.get("thinking").is_none());
        assert!(json.get("metadata").is_none());
    }

    #[test]
    fn test_create_message_request_with_all_fields() {
        let request = CreateMessageRequest {
            model: "claude-sonnet-4-20250514".to_string(),
            messages: vec![serde_json::json!({"role": "user", "content": "Hello"})],
            system: Some(vec![
                serde_json::json!({"type": "text", "text": "You are helpful."}),
            ]),
            tools: Some(vec![
                serde_json::json!({"name": "bash", "description": "Run bash"}),
            ]),
            max_tokens: 8192,
            stream: true,
            thinking: Some(serde_json::json!({"type": "enabled", "budget_tokens": 1024})),
            metadata: Some(serde_json::json!({"user_id": "test"})),
            session_id: Some("test-session".to_string()),
        };
        let json = serde_json::to_value(&request).unwrap();
        assert!(json.get("system").is_some());
        assert!(json.get("tools").is_some());
        assert!(json.get("thinking").is_some());
        assert!(json.get("metadata").is_some());
        // The routing session id is header-only and must never enter the body.
        assert!(json.get("session_id").is_none());
    }

    // --- ApiErrorDetail tests ---

    #[test]
    fn test_api_error_detail_deserialization() {
        let json = r#"{"type":"overloaded_error","message":"The API is overloaded"}"#;
        let detail: ApiErrorDetail = serde_json::from_str(json).unwrap();
        assert_eq!(detail.error_type, "overloaded_error");
        assert_eq!(detail.message, "The API is overloaded");
    }

    // --- ApiError Display tests ---

    #[test]
    fn test_api_error_display() {
        assert_eq!(format!("{}", ApiError::AuthError), "Auth error (401)");
        assert_eq!(format!("{}", ApiError::RateLimited), "Rate limited (429)");
        assert_eq!(
            format!("{}", ApiError::ServerError { status: 503 }),
            "Server error (503)"
        );
        assert_eq!(
            format!(
                "{}",
                ApiError::BadRequest {
                    message: "invalid".to_string()
                }
            ),
            "Bad request (400): invalid"
        );
    }
}
