use std::sync::Arc;
use tokio::sync::mpsc;

use crate::api::client::ApiError;
use crate::api::fallback::{FallbackAction, FallbackController};
use crate::api::unified::UnifiedStream;
use crate::engine::api_builder::build_api_request;
use crate::engine::compact::{
    adaptive_keep_recent, compact_messages, reactive_compact, record_compact_feedback,
};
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

fn build_model_config(
    config: &QueryLoopConfig,
    model: String,
    messages: &[Message],
) -> QueryLoopConfig {
    QueryLoopConfig {
        api_client: Arc::clone(&config.api_client),
        tools: config.tools.clone(),
        expanded_tools: Arc::clone(&config.expanded_tools),
        model,
        max_turns: config.max_turns,
        cwd: config.cwd.clone(),
        custom_system_prompt: config.custom_system_prompt.clone(),
        append_system_prompt: config.append_system_prompt.clone(),
        project_instructions: config.project_instructions.clone(),
        git_info: config.git_info.clone(),
        thinking_config: config.thinking_config.clone(),
        abort_rx: config.abort_rx.clone(),
        session_id: config.session_id.clone(),
        fallback_models: config.fallback_models.clone(),
        max_retries_per_model: config.max_retries_per_model,
        token_counter: Arc::clone(&config.token_counter),
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: config.session_memory.as_ref().map(Arc::clone),
        compact_fail_count: config.compact_fail_count,
        recent_messages_for_rules: messages.to_vec(),
        file_cache: config.file_cache.as_ref().map(Arc::clone),
        tool_result_store: config.tool_result_store.as_ref().map(Arc::clone),
        initial_budget: None,
        cached_rules_raw: config.cached_rules_raw.clone(),
        adaptive_compact: AdaptiveCompactTracker::new(),
        tool_health: Arc::clone(&config.tool_health),
        permission: config.permission.clone(),
        telemetry: None,
        evolution: None,
        context_window: config.context_window,
        auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
        max_budget_usd: config.max_budget_usd,
        max_tokens_budget: config.max_tokens_budget,
        max_tokens: config.max_tokens,
        micro_compact: config.micro_compact,
        sessions_dir: config.sessions_dir.clone(),
        api_timeout_secs: config.api_timeout_secs,
    }
}

fn pop_trailing_user_message(messages: &mut Vec<Message>, reason: &str) {
    if let Some(last) = messages.last() {
        if matches!(&last.content, MessageContent::User { .. }) {
            eprintln!("{reason}, removing last user message to keep history clean");
            messages.pop();
        }
    }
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
            eprintln!("Rate limited on {model}, retrying (attempt {attempt})...");
            tokio::time::sleep(delay).await;
            ApiCallOutcome::Retry
        }
        FallbackAction::Fallback { from, to } => {
            eprintln!("Rate limited on {from}, falling back to {to}");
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
        eprintln!(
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

    eprintln!(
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

fn apply_reactive_compact(messages: &mut Vec<Message>, config: &QueryLoopConfig) {
    reactive_compact(messages, None);
    if let Some(ref sm) = config.session_memory {
        sm.rebase(messages.len());
    }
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
        eprintln!("Bad request (likely context overflow), auto-compacting...");
        if config.compact_fail_count >= MAX_COMPACT_FAILURES {
            eprintln!(
                "Compact circuit breaker: {} consecutive failures, trying reactive compact",
                config.compact_fail_count
            );
            apply_reactive_compact(messages, config);
            emit_progress(tx, "Reactive compact applied, retrying...".to_string()).await;
            return ApiCallOutcome::Retry;
        }
        let keep = adaptive_keep_recent(&config.adaptive_compact);
        let tokens_before = estimate_tokens(messages);
        match compact_messages(messages, tx.clone(), &*config, keep).await {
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
                apply_reactive_compact(messages, config);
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

    let timeout_secs = if config.api_timeout_secs > 0 {
        config.api_timeout_secs
    } else {
        API_CALL_TIMEOUT_SECS
    };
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
                "API call timed out after 5 minutes".to_string(),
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
}
