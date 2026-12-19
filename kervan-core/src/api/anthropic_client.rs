//! Anthropic Messages API adapter: sends the shared protocol request
//! as-is (it is already Anthropic-shaped) and parses Anthropic SSE
//! streams back into protocol events.

use super::error_scrub::{log_retry_after, scrub_error_body};
use super::protocol::{ApiClientConfig, ApiError, CreateMessageRequest};
use crate::mesh::wire_scrubber::WireScrubber;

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
    /// Installed by the daemon from `config.wire_secret_values()` so provider
    /// error bodies cannot carry configured exact secrets into `ApiError`
    /// (#1220). Default has no exact secrets, only credential patterns.
    scrubber: WireScrubber,
}

mod sse_stream;
pub use sse_stream::SseStream;

// --- Client implementation ---

const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
const DEFAULT_MAX_RETRIES: u32 = 3;
const API_VERSION: &str = "2023-06-01";

// Long timeouts for streaming — SSE connections can stay open for minutes.
const API_CONNECT_TIMEOUT_SECS: u64 = 30;
const API_POOL_IDLE_TIMEOUT_SECS: u64 = 600;
const API_TCP_KEEPALIVE_SECS: u64 = 30;

/// Strip provider-native `reasoning_details` entries from thinking
/// blocks (#1055): the internal model preserves them for OpenRouter
/// replay, but they are an unknown field on the Anthropic wire shape.
/// An encrypted-only, unsigned block (no readable text and no
/// signature) becomes an unsigned empty thinking block once its
/// details are stripped, which the Anthropic API rejects; the
/// details carry no continuity on this wire, so such blocks are
/// dropped, along with any message left with an empty content array.
/// A signed block — even an otherwise-empty one — is retained (#1138):
/// its signature is native Anthropic wire shape and carries the
/// continuity the stripped details cannot. "Signed" here means a
/// non-blank string signature; this is intentionally stricter than
/// api_builder's content check, which counts any `Some(signature)` as
/// content (`engine/api_builder.rs`, the `|| signature.is_some()`
/// clause) — a blank signature keeps the turn alive there but does
/// not survive this strip, which is the safe direction.
fn strip_reasoning_details(messages: &mut Vec<serde_json::Value>) {
    for msg in messages.iter_mut() {
        if let Some(blocks) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            blocks.retain_mut(|block| {
                if block.get("type").and_then(|t| t.as_str()) != Some("thinking") {
                    return true;
                }
                let Some(obj) = block.as_object_mut() else {
                    return true;
                };
                let had_details = obj.remove("reasoning_details").is_some();
                let text_empty = obj
                    .get("thinking")
                    .and_then(|t| t.as_str())
                    .is_none_or(|t| t.trim().is_empty());
                let has_signature = obj
                    .get("signature")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| !s.trim().is_empty());
                !(had_details && text_empty && !has_signature)
            });
        }
    }
    messages.retain(|msg| {
        msg.get("content")
            .and_then(|c| c.as_array())
            .is_none_or(|a| !a.is_empty())
    });
}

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
            scrubber: WireScrubber::default(),
        }
    }

    /// Install the daemon's configured scrubber before the client is shared.
    pub fn with_scrubber(mut self, scrubber: WireScrubber) -> Self {
        self.scrubber = scrubber;
        self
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
        mut request: CreateMessageRequest,
    ) -> Result<SseStream, ApiError> {
        strip_reasoning_details(&mut request.messages);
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
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let raw = response
                .text()
                .await
                .unwrap_or_else(|_| "Failed to read error body".to_string());
            let message = scrub_error_body(&self.scrubber, &raw);
            log_retry_after(&self.scrubber, retry_after.as_deref());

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

#[cfg(test)]
mod tests;
