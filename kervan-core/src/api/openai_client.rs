/// OpenAI-compatible API client.
///
/// Translates Kervan's Anthropic-format requests into OpenAI chat completion
/// requests, and translates OpenAI SSE responses back into ApiStreamEvent
/// so that QueryEngine works without changes.
use serde_json::Value;

use super::error_scrub::{log_retry_after, scrub_error_body};
use super::protocol::{ApiClientConfig, ApiError, ApiStreamEvent, CreateMessageRequest};
use crate::mesh::wire_scrubber::WireScrubber;

mod normalize;
mod sse_stream;
mod turn_builder;

pub use sse_stream::OpenAiSseStream;

const DEFAULT_OPENAI_URL: &str = "https://api.openai.com";

/// TCP connect timeout — fail fast when the endpoint is unreachable.
const OPENAI_CONNECT_TIMEOUT_SECS: u64 = 30;
/// Idle keep-alive window before pooled connections are dropped.
const OPENAI_POOL_IDLE_TIMEOUT_SECS: u64 = 90;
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

        Ok(OpenAiSseStream::new(response.bytes_stream()).with_scrubber(self.scrubber.clone()))
    }
}

#[cfg(test)]
mod tests;
