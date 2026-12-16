//! API summarisation call used by compaction.

use super::{EngineError, QueryEngine};
use crate::api::protocol::CreateMessageRequest;

impl QueryEngine {
    /// Call the API to generate a summary of old messages.
    ///
    /// Bounded by the same wall-clock timeout as the sibling compaction
    /// paths (`api_timeout_secs`, default 300s). Abort, stream errors, an
    /// `Error` event, EOF before `MessageStop`, and empty text all fail
    /// via the shared collector — never partial text — so the caller
    /// leaves history untouched on any of them (#1184).
    pub(super) async fn call_api_for_summary(&self, prompt: &str) -> Result<String, EngineError> {
        let request = CreateMessageRequest {
            model: self.config.model.clone(),
            messages: vec![serde_json::json!({
                "role": "user",
                "content": prompt,
            })],
            system: Some(vec![serde_json::json!({
                "type": "text",
                "text": "You are a conversation summariser. Produce a concise summary.",
            })]),
            tools: None,
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: self.config.session_id.clone(),
        };

        let timeout_secs = if self.config.api_timeout_secs > 0 {
            self.config.api_timeout_secs
        } else {
            crate::engine::failover::API_CALL_TIMEOUT_SECS
        };
        let round_trip = async {
            let stream = self
                .config
                .api_client
                .create_message_stream(request)
                .await
                .map_err(|e| EngineError {
                    code: "api_error".to_string(),
                    message: format!("Failed to call API for summary: {}", e),
                    details: None,
                })?;
            crate::engine::compact::collect_summary_text(stream, self.abort_rx.clone()).await
        };
        match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), round_trip).await {
            Ok(result) => result,
            Err(_) => Err(EngineError {
                code: "compact_failed".to_string(),
                message: format!("Summary API call timed out after {}s", timeout_secs),
                details: None,
            }),
        }
    }
}
