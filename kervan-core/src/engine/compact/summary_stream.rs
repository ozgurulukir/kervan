//! Shared summary-stream collection for every compaction path (#1184).

use futures::StreamExt;

use crate::api::protocol::ApiStreamEvent;
use crate::api::unified::UnifiedStream;
use crate::engine::query_engine::EngineError;

pub(super) fn engine_error(code: &str, message: String) -> EngineError {
    EngineError {
        code: code.to_string(),
        message,
        details: None,
    }
}

/// Collect a summary stream to completion. Abort, a stream error, an
/// `Error` event, EOF before `MessageStop`, and empty/whitespace text all
/// fail instead of yielding partial text, so no caller can commit a
/// truncated summary as if it were the summary.
pub(crate) async fn collect_summary_text(
    mut stream: UnifiedStream,
    abort_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<String, EngineError> {
    let mut summary_text = String::new();
    let mut saw_message_stop = false;
    loop {
        let event_result = tokio::select! {
            r = stream.next() => r,
            _ = crate::engine::wait_for_abort(abort_rx.clone()) => {
                crate::log_lifecycle!(info, "Compact summary aborted by user");
                return Err(engine_error("compact_aborted", "User aborted compaction".to_string()));
            }
        };
        let Some(event_result) = event_result else {
            break;
        };
        match event_result {
            Ok(ApiStreamEvent::ContentBlockDelta { delta, .. }) => {
                if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                    summary_text.push_str(text);
                }
            }
            Ok(ApiStreamEvent::MessageStop) => {
                saw_message_stop = true;
                break;
            }
            Ok(ApiStreamEvent::Error { error }) => {
                return Err(engine_error(&error.error_type, error.message));
            }
            Ok(_) => {}
            Err(e) => {
                return Err(engine_error(
                    "compact_failed",
                    format!("Summary stream failed: {}", e),
                ));
            }
        }
    }
    if !saw_message_stop {
        return Err(engine_error(
            "compact_failed",
            "Summary stream ended before completion".to_string(),
        ));
    }
    if summary_text.trim().is_empty() {
        return Err(engine_error(
            "empty_summary",
            "Summary API returned an empty summary; history left untouched".to_string(),
        ));
    }
    Ok(summary_text)
}
