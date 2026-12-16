//! Token-budget evaluation and mid-loop compaction reaction (#1166, #1170),
//! split out of `query_loop.rs` to keep it under the length ratchet.

use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::engine::compact::{
    adaptive_keep_recent, compact_messages, micro_compact, reactive_compact,
    record_compact_feedback,
};
use crate::engine::query_engine::{
    estimate_tokens, EngineError, EngineEvent, MicroCompactConfig, QueryLoopConfig,
};
use crate::engine::token_counter::BudgetStatus;
use crate::engine::transcript_persist::session_memory_compact_and_persist;
use crate::models::message::Message;

/// How many compaction rounds a Blocking budget allows before giving up when
/// each round lowers tokens but the real TokenCounter budget stays Blocking.
const MAX_BLOCKING_COMPACT_ROUNDS: usize = 3;

/// Clear old large payloads, logging a summary when anything changed (#1169).
pub(super) fn apply_micro_compact(messages: &mut [Message], cfg: MicroCompactConfig) {
    let stats = micro_compact(messages, cfg);
    if stats.changed() {
        crate::log_lifecycle!(
            info,
            "Micro-compact cleared {} large payload(s), freeing {} chars",
            stats.cleared,
            stats.chars_freed
        );
    }
}

/// Compute the current token-budget status, preferring the pre-computed
/// budget on the first turn to avoid a redundant lock + tiktoken estimate.
pub(super) async fn compute_token_budget(
    messages: &[Message],
    turn_count: u32,
    config: &mut QueryLoopConfig,
) -> (BudgetStatus, u64) {
    if turn_count == 0 {
        if let Some(precomputed) = config.initial_budget.take() {
            precomputed
        } else {
            let counter = config.token_counter.lock().await;
            let est = counter.current_estimate(messages);
            (counter.budget_status_given(est), est)
        }
    } else {
        let counter = config.token_counter.lock().await;
        let est = counter.current_estimate(messages);
        (counter.budget_status_given(est), est)
    }
}

/// React to the token-budget status: warn on `Warning`, auto-compact
/// (session-memory first, then API compaction, then reactive fallback) on
/// `Blocking`/`Compact`. On `Blocking`, if every strategy fails to make
/// token progress, returns `compact_no_progress` so the loop terminates with
/// an operator-visible error instead of sending an over-budget request.
pub(super) async fn enforce_token_budget(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &mut QueryLoopConfig,
    budget_status: BudgetStatus,
    current_tokens: u64,
) -> Result<(), EngineError> {
    match budget_status {
        BudgetStatus::Warning => {
            warn!(
                "Token budget warning: {} tokens (approaching limit)",
                current_tokens
            );
            Ok(())
        }
        BudgetStatus::Blocking | BudgetStatus::Compact => {
            let is_blocking = budget_status == BudgetStatus::Blocking;
            info!(
                "Token budget {} ({} tokens), auto-compacting mid-loop",
                if is_blocking { "BLOCKING" } else { "compact" },
                current_tokens
            );
            let _ = tx.send(EngineEvent::Progress {
                tool_use_id: String::new(),
                data: serde_json::json!({"message": format!("Context approaching limit ({} est. tokens), compacting...", current_tokens)}),
            }).await;

            let mut rounds = 0usize;
            loop {
                let tokens_before = estimate_tokens(messages);
                let mut made_progress = false;
                let mut failure_reason = String::new();

                // Circuit breaker: skip API compact after too many consecutive failures.
                if config.compact_fail_count >= crate::engine::failover::MAX_COMPACT_FAILURES {
                    warn!(
                        "Compact circuit breaker: {} consecutive failures, skipping",
                        config.compact_fail_count
                    );
                    failure_reason = format!(
                        "compact circuit breaker open after {} consecutive failures",
                        config.compact_fail_count
                    );
                } else {
                    // Try session_memory_compact first (no API call needed).
                    let session_ok =
                        session_memory_compact_and_persist(messages, config, true).await;

                    if session_ok {
                        if let Some(ref sm) = config.session_memory {
                            sm.set_message_count(messages.len());
                        }
                        record_compact_feedback(
                            &mut config.adaptive_compact,
                            messages,
                            tokens_before,
                        );
                        info!("Mid-loop session-memory compact succeeded");
                        config.compact_fail_count = 0;
                        made_progress = true;
                    } else {
                        let keep = adaptive_keep_recent(&config.adaptive_compact);
                        match compact_messages(messages, tx.clone(), &*config, keep, true).await {
                            Ok(_) => {
                                if let Some(ref sm) = config.session_memory {
                                    sm.set_message_count(messages.len());
                                }
                                record_compact_feedback(
                                    &mut config.adaptive_compact,
                                    messages,
                                    tokens_before,
                                );
                                info!("Mid-loop auto-compact succeeded");
                                config.compact_fail_count = 0;
                                made_progress = true;
                            }
                            Err(e) => {
                                warn!("Mid-loop auto-compact failed: {}", e.message);
                                config.compact_fail_count += 1;
                                failure_reason = e.message;
                            }
                        }
                    }
                }

                if !made_progress {
                    if config.is_aborted() {
                        return Err(EngineError {
                            code: "compact_aborted".to_string(),
                            message: "User aborted compaction".to_string(),
                            details: None,
                        });
                    }
                    // Reactive fallback: drop oldest turns by cumulative token size.
                    let reactive_before = estimate_tokens(messages);
                    reactive_compact(messages, None);
                    let reactive_after = estimate_tokens(messages);
                    if reactive_after < reactive_before {
                        if let Some(ref sm) = config.session_memory {
                            sm.rebase(messages.len());
                        }
                        record_compact_feedback(
                            &mut config.adaptive_compact,
                            messages,
                            reactive_before,
                        );
                        crate::engine::transcript_persist::persist_compacted_transcript(
                            config.session_id.as_deref(),
                            config.sessions_dir.as_deref(),
                            messages,
                        )
                        .await;
                        info!(
                            "Reactive compact fallback: {} -> {} est. tokens",
                            reactive_before, reactive_after
                        );
                        made_progress = true;
                    } else if failure_reason.is_empty() {
                        failure_reason = "reactive fallback could not drop any turn".to_string();
                    }
                }

                if !made_progress {
                    if is_blocking {
                        return Err(EngineError {
                            code: "compact_no_progress".to_string(),
                            message: format!(
                                "Cannot continue: context is over the blocking token budget ({} est. tokens) and compaction made no progress ({}). To fix, start a new conversation or clear context with /clear.",
                                current_tokens, failure_reason
                            ),
                            details: None,
                        });
                    }
                    return Ok(());
                }
                if !is_blocking {
                    return Ok(());
                }

                // A token drop alone is not enough on the Blocking path: re-check
                // against the real TokenCounter budget and keep compacting while
                // the history is still over the blocking threshold.
                let (remaining_tokens, remaining_status) = {
                    let counter = config.token_counter.lock().await;
                    let est = counter.current_estimate(messages);
                    (est, counter.budget_status_given(est))
                };
                if remaining_status != BudgetStatus::Blocking {
                    return Ok(());
                }
                rounds += 1;
                if rounds >= MAX_BLOCKING_COMPACT_ROUNDS {
                    return Err(EngineError {
                        code: "compact_no_progress".to_string(),
                        message: format!(
                            "Cannot continue: context is still over the blocking token budget ({} est. tokens) after {} compaction round(s). To fix, start a new conversation or clear context with /clear.",
                            remaining_tokens, rounds
                        ),
                        details: None,
                    });
                }
                info!(
                    "Compaction lowered tokens but budget is still BLOCKING ({} est. tokens); compacting again (round {})",
                    remaining_tokens,
                    rounds + 1
                );
            }
        }
        _ => Ok(()), // Normal
    }
}

/// Route a failed mid-loop budget enforcement to exactly one terminal event:
/// an abort during compaction shares the loop-top abort exit, every other
/// failure keeps the operator-visible error path (#1209).
#[allow(clippy::too_many_arguments)]
pub(super) async fn finish_budget_error(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
    traj_prompt: &str,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
    start_time: std::time::Instant,
    cost_tracker: &crate::engine::cost_tracker::CostTracker,
    total_usage: crate::models::message::Usage,
    turn_count: u32,
    err: EngineError,
    metrics: crate::engine::telemetry::types::TurnMetrics,
) {
    if err.code == "compact_aborted" {
        super::abort_turn(
            messages,
            tx,
            config,
            traj_prompt,
            traj_actions,
            pending_nudge,
            start_time,
            cost_tracker,
            total_usage,
            turn_count,
            metrics,
        )
        .await;
        return;
    }
    let _ = tx.send(EngineEvent::Error(err.clone())).await;
    super::telemetry_exit::finalize_error_query(
        config,
        traj_prompt,
        traj_actions,
        pending_nudge,
        tx,
        start_time,
        cost_tracker,
        total_usage,
        turn_count,
        err,
        None,
        metrics,
    )
    .await;
}

/// Build the terminal error for an exhausted API retry budget.
pub(super) fn retry_limit_error(reason: &str, attempts: u32, budget: u32) -> EngineError {
    EngineError {
        code: reason.to_string(),
        message: format!(
            "API retry limit reached after {} retries (limit {}); stopping to avoid an unbounded retry loop",
            attempts, budget
        ),
        details: None,
    }
}
