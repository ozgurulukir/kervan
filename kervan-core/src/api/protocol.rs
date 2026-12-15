//! Shared provider protocol types: the engine-facing request, the stream
//! events both adapters emit at the `UnifiedClient` boundary, and the
//! neutral error/config vocabulary. Provider-specific wire dialects live
//! in the adapter modules (`anthropic_client` passthrough,
//! `openai_client` with its per-turn builder and SSE normalizer);
//! this module owns only the common vocabulary the engine speaks.
//!
//! The `ApiStreamEvent` surface stays the ingest contract for both
//! adapters (#1055): the Anthropic adapter deserializes it directly from
//! the wire, the OpenAI adapter emits it from its internal
//! `NormalizedEvent`s, and `engine::stream_ingest` consumes exactly one
//! event shape regardless of backend. Splitting it per provider was
//! considered and dropped as slice 4 — it would fork ingest per backend
//! for no wire-visible gain.

use serde::{Deserialize, Serialize};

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
    /// Stop for the block at `index`. The event carries no kind, so
    /// ingest resolves the topmost open block with this index — the
    /// contract is that translators emit stops LIFO per index and
    /// never interleave a second block (e.g. `Unknown`) under the
    /// same index while a stop for the block beneath is outstanding
    /// (#1080). Violating it swallows the stop; the block beneath
    /// then finalizes only via the `message_stop` drain.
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

#[cfg(test)]
mod tests;
