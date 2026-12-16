use tokio::sync::mpsc;

use crate::api::fallback::{FallbackAction, FallbackController};
use crate::api::protocol::ApiError;
use crate::api::unified::UnifiedStream;
use crate::engine::api_builder::build_api_request;
use crate::engine::compact::{adaptive_keep_recent, compact_messages, record_compact_feedback};
use crate::engine::query_engine::{
    estimate_tokens, AdaptiveCompactTracker, EngineError, EngineEvent, QueryLoopConfig,
};
use crate::models::message::{Message, MessageContent};

/// Hard ceiling for one streaming LLM call; derived from the daemon default so it cannot drift.
pub const API_CALL_TIMEOUT_SECS: u64 = crate::config::default_network_api_timeout_secs();

/// Maximum consecutive compact failures before the circuit breaker trips.
pub const MAX_COMPACT_FAILURES: usize = 3;

const MAX_SERVER_RETRIES: u32 = 3;

/// Outcome of building and sending one API request through the fallback machinery.
pub enum ApiCallOutcome {
    /// A live SSE stream to ingest.
    Stream(UnifiedStream),
    /// Transient failure handled by retrying the loop (backoff/fallback applied).
    Retry,
    /// Fatal failure: an Error event was already sent to `tx`; the payload is
    /// carried back so the loop can record a trajectory before returning.
    Fatal(EngineError),
}

/// Last-10 snapshot for rules path-matching: the consumer
/// (`extract_recent_file_paths(.., 10)`) only reads the tail, so slice
/// instead of cloning the whole history per attempt (#1198).
pub(crate) fn recent_messages_snapshot(messages: &[Message]) -> Vec<Message> {
    messages[messages.len().saturating_sub(10)..].to_vec()
}

fn build_model_config(
    config: &QueryLoopConfig,
    model: String,
    messages: &[Message],
) -> QueryLoopConfig {
    QueryLoopConfig {
        model,
        // A fallback attempt is a fresh sub-query: drop parent/team lineage,
        // pre-computed budgets, telemetry sinks and learned compact state.
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        recent_messages_for_rules: recent_messages_snapshot(messages),
        initial_budget: None,
        adaptive_compact: AdaptiveCompactTracker::new(),
        telemetry: None,
        evolution: None,
        ..config.clone()
    }
}

/// True when a user-role message is a tool-result turn rather than a
/// genuine prompt: it carries an explicit `tool_use_result`, or its content
/// array is all `tool_result` blocks. Mirrors the reactive_compact
/// turn-start detection (`compact/strategies.rs`) so the failover paths and
/// compaction agree on what a removable prompt looks like (#637).
pub(crate) fn is_tool_result_turn(msg: &Message) -> bool {
    let MessageContent::User {
        message,
        tool_use_result,
        ..
    } = &msg.content
    else {
        return false;
    };
    if tool_use_result.is_some() {
        return true;
    }
    match &message.content {
        serde_json::Value::Array(arr) => {
            !arr.is_empty()
                && arr
                    .iter()
                    .all(|b| b.get("type").and_then(|v| v.as_str()) == Some("tool_result"))
        }
        _ => false,
    }
}

fn pop_trailing_user_message(messages: &mut Vec<Message>, reason: &str) {
    let Some(last) = messages.last() else {
        return;
    };
    if !matches!(&last.content, MessageContent::User { .. }) {
        return;
    }
    if is_tool_result_turn(last) {
        // A 400/timeout on a tool-continuation turn must not discard the
        // tool results the model was about to read (#637): leave history
        // untouched and let validate_and_fix_tool_messages repair it at
        // the next request.
        crate::log_lifecycle!(
            warn,
            "{reason}: trailing user message is a tool-result turn; history left intact"
        );
        return;
    }
    crate::log_lifecycle!(
        warn,
        "{reason}, removing last user message to keep history clean"
    );
    messages.pop();
}

async fn fatal_api_outcome(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    reason: &str,
    code: &str,
    message: String,
    details: Option<serde_json::Value>,
) -> ApiCallOutcome {
    pop_trailing_user_message(messages, reason);
    let err = EngineError {
        code: code.to_string(),
        message,
        details,
    };
    let _ = tx.send(EngineEvent::Error(err.clone())).await;
    ApiCallOutcome::Fatal(err)
}

async fn emit_progress(tx: &mpsc::Sender<EngineEvent>, message: String) {
    let _ = tx
        .send(EngineEvent::Progress {
            tool_use_id: String::new(),
            data: serde_json::json!({ "message": message }),
        })
        .await;
}

async fn handle_rate_limit(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    fallback_controller: &mut FallbackController,
) -> ApiCallOutcome {
    match fallback_controller.on_rate_limit() {
        FallbackAction::Retry {
            model,
            attempt,
            delay,
        } => {
            crate::log_lifecycle!(
                warn,
                "Rate limited on {model}, retrying (attempt {attempt})..."
            );
            tokio::time::sleep(delay).await;
            ApiCallOutcome::Retry
        }
        FallbackAction::Fallback { from, to } => {
            crate::log_lifecycle!(warn, "Rate limited on {from}, falling back to {to}");
            let _ = tx
                .send(EngineEvent::ModelFallback {
                    from_model: from,
                    to_model: to,
                })
                .await;
            ApiCallOutcome::Retry
        }
        FallbackAction::Exhausted {
            models_tried,
            total_retries,
        } => {
            let error_msg = format!(
                "All models exhausted after {} retries. Tried: {}",
                total_retries,
                models_tried.join(", ")
            );
            fatal_api_outcome(
                messages,
                tx,
                "All models exhausted",
                "all_models_exhausted",
                error_msg,
                Some(serde_json::json!({
                    "models_tried": models_tried,
                    "total_retries": total_retries,
                })),
            )
            .await
        }
    }
}

async fn handle_server_error(
    status: u16,
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    fallback_controller: &mut FallbackController,
) -> ApiCallOutcome {
    let retry_count = fallback_controller.server_error_count();
    if retry_count < MAX_SERVER_RETRIES {
        let delay = std::time::Duration::from_millis(1000 * 2u64.pow(retry_count));
        crate::log_lifecycle!(
            warn,
            "Server error {} on {}, retrying in {:?} (attempt {}/{})...",
            status,
            fallback_controller.current_model(),
            delay,
            retry_count + 1,
            MAX_SERVER_RETRIES
        );
        fallback_controller.on_server_error();
        tokio::time::sleep(delay).await;
        return ApiCallOutcome::Retry;
    }

    crate::log_lifecycle!(
        warn,
        "Server error {} on {} after {} retries, trying fallback...",
        status,
        fallback_controller.current_model(),
        MAX_SERVER_RETRIES
    );
    match fallback_controller.on_server_error_exhausted() {
        FallbackAction::Fallback { from, to } => {
            let _ = tx
                .send(EngineEvent::ModelFallback {
                    from_model: from,
                    to_model: to,
                })
                .await;
            ApiCallOutcome::Retry
        }
        _ => {
            fatal_api_outcome(
                messages,
                tx,
                "Server error exhausted",
                "api_server_error",
                format!("Server error {status} after exhausting retries and fallbacks"),
                None,
            )
            .await
        }
    }
}

async fn apply_reactive_compact(messages: &mut Vec<Message>, config: &QueryLoopConfig) {
    crate::engine::transcript_persist::apply_reactive_compact_and_persist(messages, config).await;
}

fn is_context_overflow_message(message: &str) -> bool {
    let lower = message.to_lowercase();
    // Only specific provider markers count as context overflow. Generic
    // "token"/"context" substrings misclassify ordinary 400s such as
    // "max_tokens: 16384 > 8192 supported" into the compact-and-retry loop
    // (issue #438).
    lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("prompt is too long")
        || lower.contains("model_context_window_exceeded")
}

async fn handle_bad_request(
    message: String,
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &mut QueryLoopConfig,
) -> ApiCallOutcome {
    if is_context_overflow_message(&message) {
        crate::log_lifecycle!(
            warn,
            "Bad request (likely context overflow), auto-compacting..."
        );
        if config.compact_fail_count >= MAX_COMPACT_FAILURES {
            crate::log_lifecycle!(
                warn,
                "Compact circuit breaker: {} consecutive failures, trying reactive compact",
                config.compact_fail_count
            );
            apply_reactive_compact(messages, config).await;
            emit_progress(tx, "Reactive compact applied, retrying...".to_string()).await;
            return ApiCallOutcome::Retry;
        }
        let keep = adaptive_keep_recent(&config.adaptive_compact);
        let tokens_before = estimate_tokens(messages);
        match compact_messages(messages, tx.clone(), &*config, keep, true).await {
            Ok(_) => {
                if let Some(ref sm) = config.session_memory {
                    sm.rebase(messages.len());
                }
                record_compact_feedback(&mut config.adaptive_compact, messages, tokens_before);
                config.compact_fail_count = 0;
                emit_progress(tx, "Auto-compacted context and retrying...".to_string()).await;
                return ApiCallOutcome::Retry;
            }
            Err(_) => {
                config.compact_fail_count += 1;
                if !config.is_aborted() {
                    apply_reactive_compact(messages, config).await;
                }
            }
        }
    }

    pop_trailing_user_message(messages, "Bad request");
    if let Some(ref sm) = config.session_memory {
        sm.rebase(messages.len());
    }
    let err = EngineError {
        code: "api_bad_request".to_string(),
        message,
        details: None,
    };
    let _ = tx.send(EngineEvent::Error(err.clone())).await;
    ApiCallOutcome::Fatal(err)
}

/// Build the API request for the current model and send it (with timeout),
/// handling rate limits / server errors via the FallbackController.
pub async fn call_api_with_fallback(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &mut QueryLoopConfig,
    fallback_controller: &mut FallbackController,
    current_tokens: u64,
) -> ApiCallOutcome {
    let model = fallback_controller.current_model().to_string();
    let current_config = build_model_config(config, model.clone(), messages);
    let request = build_api_request(messages, &current_config);

    emit_progress(
        tx,
        format!(
            "Calling {} ({} messages, ~{} tokens)...",
            model,
            messages.len(),
            current_tokens
        ),
    )
    .await;

    let timeout_secs = crate::engine::stream_ingest::stream_timeout_secs(config);
    let stream_result = match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        config.api_client.create_message_stream(request),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => {
            return fatal_api_outcome(
                messages,
                tx,
                "API timeout",
                "timeout",
                format!("API call timed out after {timeout_secs}s"),
                None,
            )
            .await;
        }
    };

    match stream_result {
        Ok(stream) => {
            // A healthy response ends any consecutive-failure streak: without
            // this reset, three non-consecutive 429/5xx spread across a long
            // query — each followed by healthy turns — would trip the
            // exhausted branch (issue #414 defect 1).
            fallback_controller.on_success();
            ApiCallOutcome::Stream(stream)
        }
        Err(ApiError::RateLimited) => handle_rate_limit(messages, tx, fallback_controller).await,
        Err(ApiError::ServerError { status }) => {
            handle_server_error(status, messages, tx, fallback_controller).await
        }
        Err(ApiError::BadRequest { message }) => {
            handle_bad_request(message, messages, tx, config).await
        }
        Err(e) => {
            fatal_api_outcome(messages, tx, "API error", "api_error", format!("{e}"), None).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_overflow_markers_only() {
        assert!(is_context_overflow_message(
            "This model's maximum context length is 8192 tokens"
        ));
        assert!(is_context_overflow_message("context_length_exceeded"));
        assert!(is_context_overflow_message("PROMPT IS TOO LONG"));
        assert!(is_context_overflow_message("model_context_window_exceeded"));
        // A plain parameter error must not be treated as context overflow.
        assert!(!is_context_overflow_message(
            "max_tokens: 16384 > 8192 supported"
        ));
        assert!(!is_context_overflow_message("invalid context parameter"));
    }

    fn user_prompt(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::json!(text),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    fn tool_result_turn() -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::json!([
                        { "type": "tool_result", "tool_use_id": "t1", "content": "out" }
                    ]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    /// Regression (#637): a fatal API outcome on a tool-continuation turn
    /// must not discard the trailing tool-result message.
    #[test]
    fn pop_keeps_trailing_tool_result_turn() {
        let mut messages = vec![user_prompt("run the tool"), tool_result_turn()];
        pop_trailing_user_message(&mut messages, "Bad request");
        assert_eq!(messages.len(), 2, "tool-result turn must survive");
        assert!(is_tool_result_turn(messages.last().unwrap()));
    }

    #[test]
    fn pop_still_removes_trailing_genuine_prompt() {
        let mut messages = vec![
            user_prompt("first"),
            tool_result_turn(),
            user_prompt("retry prompt"),
        ];
        pop_trailing_user_message(&mut messages, "Bad request");
        assert_eq!(messages.len(), 2, "a genuine trailing prompt is removed");
        assert!(is_tool_result_turn(messages.last().unwrap()));

        let mut single = vec![user_prompt("only")];
        pop_trailing_user_message(&mut single, "Bad request");
        assert!(single.is_empty(), "plain prompt pop still works");
    }

    #[test]
    fn tool_result_turn_detection_covers_both_shapes() {
        // Shape 1: all-tool_result content array.
        assert!(is_tool_result_turn(&tool_result_turn()));
        // Shape 2: explicit tool_use_result payload.
        let mut explicit = user_prompt("ignored");
        if let MessageContent::User {
            tool_use_result, ..
        } = &mut explicit.content
        {
            *tool_use_result = Some(crate::models::message::ToolUseResult {
                tool_use_id: "t1".to_string(),
                output: serde_json::json!({}),
                is_error: false,
            });
        }
        assert!(is_tool_result_turn(&explicit));
        // Mixed content (a real prompt with an embedded block) is not a
        // tool-result turn.
        let mut mixed = tool_result_turn();
        if let MessageContent::User { message, .. } = &mut mixed.content {
            message.content = serde_json::json!([
                { "type": "tool_result", "tool_use_id": "t1", "content": "out" },
                { "type": "text", "text": "and a note" }
            ]);
        }
        assert!(!is_tool_result_turn(&mixed));
        // Empty user content array is not a tool-result turn.
        let mut empty_arr = mixed.clone();
        if let MessageContent::User { message, .. } = &mut empty_arr.content {
            message.content = serde_json::json!([]);
        }
        assert!(!is_tool_result_turn(&empty_arr));
        // Assistant messages are never tool-result turns.
        let assistant = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: crate::models::message::ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        };
        assert!(!is_tool_result_turn(&assistant));
    }
}
