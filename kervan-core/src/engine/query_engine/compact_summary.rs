//! API summarisation call used by compaction.

use super::{EngineError, QueryEngine};
use crate::api::protocol::CreateMessageRequest;
use futures::StreamExt;
use tracing::{debug, warn};

impl QueryEngine {
    /// Call the API to generate a summary of old messages.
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

        let stream_result = self.config.api_client.create_message_stream(request).await;
        let mut stream = match stream_result {
            Ok(s) => s,
            Err(e) => {
                return Err(EngineError {
                    code: "api_error".to_string(),
                    message: format!("Failed to call API for summary: {}", e),
                    details: None,
                });
            }
        };

        let mut summary_text = String::new();
        loop {
            let event_result = tokio::select! {
                r = stream.next() => r,
                _ = crate::engine::wait_for_abort(self.abort_rx.clone()) => {
                    debug!("Aborted during summary streaming");
                    break;
                }
            };
            let Some(event_result) = event_result else {
                break;
            };
            match event_result {
                Ok(event) => match event {
                    crate::api::protocol::ApiStreamEvent::ContentBlockDelta { delta, .. } => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            summary_text.push_str(text);
                        }
                    }
                    crate::api::protocol::ApiStreamEvent::MessageStop => break,
                    crate::api::protocol::ApiStreamEvent::Error { error } => {
                        return Err(EngineError {
                            code: error.error_type,
                            message: error.message,
                            details: None,
                        });
                    }
                    _ => {}
                },
                Err(e) => {
                    return Err(EngineError {
                        code: "stream_error".to_string(),
                        message: format!("{}", e),
                        details: None,
                    });
                }
            }
        }

        if summary_text.is_empty() {
            warn!(
                "Compact: API returned empty summary (model: {})",
                self.config.model
            );
            return Err(EngineError {
                code: "empty_summary".to_string(),
                message:
                    "API returned an empty summary. Try /compact again or reduce conversation size."
                        .to_string(),
                details: None,
            });
        }

        Ok(summary_text)
    }
}
