use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::api::fallback::FallbackController;
use crate::config::KervanConfig;
use crate::engine::cost_tracker::CostTracker;
use crate::engine::git_info::get_git_info_async;
use crate::engine::token_counter::BudgetStatus;
use crate::engine::transcript::{TranscriptEntry, TranscriptEntryType, TranscriptWriter};
use crate::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent, Usage,
};
use crate::tools::executor::{execute_tools_measured, ToolUseRequest};
use crate::tools::trait_def::ToolContext;

use crate::engine::query_engine::{
    estimate_tokens, EngineError, EngineEvent, NoopProgressSender, QueryLoopConfig, QueryStatus,
    EMPTY_USAGE,
};
use crate::engine::telemetry::types::{ToolCallRecord, TurnOutcome};
use crate::engine::tool_loop::{build_tool_result_message, extract_text, extract_tool_uses};

mod promise_guard_types;
pub(crate) mod telemetry_record;
mod telemetry_terminal;
mod turn_retry_state;
mod turn_retry_state_budget;

use promise_guard_types::{PendingWork, PromiseNudgeTrigger};
use turn_retry_state::{
    BudgetAction, BudgetKind, LoopAction, StreamOutcome, TurnRetryState, MAX_FIRST_TURN_TEXT_CHARS,
};

/// How many times an empty stream (turn ended with zero content blocks) is
/// retried before the query fails with an `empty_stream` error instead of
/// reporting a silent, text-less success.
const MAX_EMPTY_STREAM_RETRIES: u32 = 2;

/// How many times a stream that ends without its terminal MessageStop/[DONE]
/// event is retried before failing (issue #560). A truncated answer is never
/// reported as a completed turn.
const MAX_TRUNCATED_STREAM_RETRIES: u32 = 2;

/// How many times a `model_context_window_exceeded` turn is retried after a
/// compaction before the query fails with a `context_overflow` error.
/// Guards against a compaction that made no progress (e.g. the whole
/// history fits inside the keep-recent window).
const MAX_OVERFLOW_COMPACT_RETRIES: u32 = 2;

/// Maximum consecutive `ApiCallOutcome::Retry` outcomes before the loop
/// terminates with a distinct `retry_limit_exceeded` error. Capped by
/// `max_turns` so a retry storm cannot outlive the configured turn budget
/// (issue #438).
const MAX_API_RETRY_ATTEMPTS: u32 = 8;

/// Effective retry budget: never larger than the configured turn limit.
fn retry_budget_for(max_turns: Option<u32>) -> u32 {
    max_turns.map_or(MAX_API_RETRY_ATTEMPTS, |m| m.min(MAX_API_RETRY_ATTEMPTS))
}

/// Resource-budget telemetry thresholds, in percent of the query's token or
/// cost budget. Each crossing is reported once per query so headless
/// consumers (teams, cron) see budget pressure before the hard stop.
const BUDGET_TELEMETRY_LEVELS: [u64; 3] = [50, 75, 90];

/// First telemetry threshold newly crossed by `percent`, or None when no new
/// threshold fired. `announced` counts the thresholds already reported for
/// this resource, so each level fires at most once per query.
fn newly_crossed_budget_level(percent: u64, announced: usize) -> Option<u64> {
    BUDGET_TELEMETRY_LEVELS
        .iter()
        .skip(announced)
        .find(|&&level| percent >= level)
        .copied()
}

/// Sleep for the delay chosen by the retry state (0 means no delay).
async fn apply_retry_delay(action: LoopAction) {
    if let LoopAction::Retry { delay_ms } = action {
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
    }
}

/// Append a transcript entry; failures are logged, never fatal
/// (a broken transcript must not take down the query loop).
async fn append_transcript(writer: &mut Option<TranscriptWriter>, entry: &TranscriptEntry) {
    if let Some(w) = writer.as_mut() {
        if let Err(e) = w.append(entry).await {
            warn!(
                "[transcript] WARNING: append failed: {} (entry type: {:?})",
                e, entry.entry_type
            );
        }
    }
}

/// Map a message's content shape to its transcript entry type. Internal
/// system/progress messages are not user or assistant turns.
fn transcript_entry_type(content: &MessageContent) -> Option<TranscriptEntryType> {
    match content {
        MessageContent::User { .. } => Some(TranscriptEntryType::UserMessage),
        MessageContent::Assistant { .. } => Some(TranscriptEntryType::AssistantMessage),
        MessageContent::System { .. } | MessageContent::Progress { .. } => None,
    }
}

pub use crate::engine::stream_ingest::send_terminal_result;

/// Await an indexing `spawn_blocking` task, folding a worker panic/join
/// failure into the task's own `Err(String)` channel with a warning. The
/// indexing path is best-effort: failures log but never abort the turn.
async fn await_index_task<T>(
    task: tokio::task::JoinHandle<Result<T, String>>,
) -> Result<T, String> {
    task.await.unwrap_or_else(|error| {
        warn!("[cross-session] WARNING: index task join failed: {}", error);
        Err(format!("index task join failed: {}", error))
    })
}

pub async fn run_query_loop(
    messages: &mut Vec<Message>,
    mut config: QueryLoopConfig,
    tx: mpsc::Sender<EngineEvent>,
) {
    let start_time = std::time::Instant::now();
    // Wall-clock query start for the promise guard's freshness-scoped
    // pending-work read (#1061): todos written before this instant
    // belong to an earlier query, not this one.
    let query_started_at = std::time::SystemTime::now();
    // Trajectory recording: the prompt that started this query (last
    // non-tool-result user message) plus the tool actions across turns.
    let traj_prompt: String = messages
        .iter()
        .rev()
        .find_map(|m| match &m.content {
            MessageContent::User {
                message,
                tool_use_result: None,
                ..
            } => match &message.content {
                serde_json::Value::String(s) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_default();
    let mut traj_actions: Vec<crate::engine::evolution::TrajectoryAction> = Vec::new();
    let mut turn_count = 0u32;
    let mut total_usage = EMPTY_USAGE;
    let mut cost_tracker = CostTracker::new();
    cost_tracker.reset_query();

    // All retry/budget/grace counters live in one pure state object (see
    // `turn_retry_state`); the loop body below only performs side effects.
    let mut state = TurnRetryState::new(config.max_turns);

    // Promise-guard firing awaiting its retry turn's telemetry row (#1058):
    // set when the guard injects, consumed (stamped) by the next recorded
    // turn — a tool turn stamps retry_had_tool_call = true, a text-only
    // finish stamps false.
    let mut pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord> = None;

    // Per-turn tracking for TurnStart/TurnEnd events
    let mut turn_id_counter: u32 = 0;
    let mut turn_start_time;
    let mut turn_tool_count: u32;
    let mut turn_input_tokens_at_start: u64;
    let mut turn_output_tokens_at_start: u64;

    // Open transcript writer if session_id is available
    let mut transcript_writer = match config.session_id.as_ref() {
        Some(sid) => {
            let res = match config.sessions_dir.as_ref() {
                Some(dir) => TranscriptWriter::open_in_dir(sid, dir).await,
                None => TranscriptWriter::open(sid).await,
            };
            match res {
                Ok(w) => Some(w),
                Err(e) => {
                    warn!("[transcript] WARNING: could not open transcript for session {}: {} — transcript will be missing", sid, e);
                    None
                }
            }
        }
        None => None,
    };

    // Open cross-session DB for indexing (errors are non-fatal). The rusqlite
    // open + WAL pragma + schema DDL are blocking disk work, so they run off
    // the async runtime; the handle is shared via Arc so per-turn indexing
    // can move a clone into spawn_blocking too. The handle MUST be awaited:
    // fire-and-forget indexing would reorder message rowids across turns and
    // corrupt the prev/next join in cross-session search.
    let cross_db = await_index_task(tokio::task::spawn_blocking(
        crate::engine::cross_session_db::CrossSessionDb::new,
    ))
    .await
    .ok()
    .map(Arc::new);

    // Stub the session row before message indexing: index_message has a
    // foreign key on sessions(id), so without this row every insert fails.
    // The full summary is upserted again (ON CONFLICT, preserving the
    // original started_at) when the session closes.
    if let (Some(ref db), Some(ref sid)) = (&cross_db, &config.session_id) {
        let now = chrono::Utc::now().to_rfc3339();
        let summary = crate::engine::cross_session_db::SessionIndex {
            id: sid.clone(),
            cwd: config.cwd.to_string_lossy().to_string(),
            model: config.model.clone(),
            started_at: now.clone(),
            ended_at: now,
            turn_count: 0,
            cost_usd: 0.0,
        };
        let db = Arc::clone(db);
        if let Err(e) = await_index_task(tokio::task::spawn_blocking(move || {
            db.index_session(summary)
        }))
        .await
        {
            warn!("[cross-session] WARNING: session not indexed: {}", e);
        }
    }

    // Write the user message that was just added (last message in the vec),
    // deriving the entry type from the message shape rather than assuming it.
    if let Some(last_msg) = messages.last() {
        if let Some(entry_type) = transcript_entry_type(&last_msg.content) {
            append_transcript(
                &mut transcript_writer,
                &TranscriptEntry {
                    timestamp: last_msg.timestamp.clone(),
                    entry_type,
                    data: serde_json::to_value(last_msg).unwrap_or_default(),
                },
            )
            .await;
        }
        // Index user message for cross-session search
        if let (Some(ref db), Some(ref sid)) = (&cross_db, &config.session_id) {
            if let MessageContent::User { message, .. } = &last_msg.content {
                let text = match &message.content {
                    serde_json::Value::String(s) => s.clone(),
                    _ => serde_json::to_string(&message.content).unwrap_or_default(),
                };
                let db = Arc::clone(db);
                let sid = sid.clone();
                let timestamp = last_msg.timestamp.clone();
                if let Err(e) = await_index_task(tokio::task::spawn_blocking(move || {
                    db.index_message(&sid, "user", &text, &timestamp)
                }))
                .await
                {
                    warn!("[cross-session] WARNING: user message not indexed: {}", e);
                }
            }
        }
    }

    // Build FallbackController from config
    let fallback_config = KervanConfig {
        model: config.model.clone(),
        fallback_models: config.fallback_models.clone(),
        max_retries_per_model: config.max_retries_per_model,
        context_window: config.context_window,
        auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
        // The executor reads this cap through the process-wide accessor, so
        // the fallback controller must see the initialized value, not the
        // struct default.
        tool_output_threshold_chars: crate::config::tool_output_threshold(),
        ..Default::default()
    };
    let mut fallback_controller = FallbackController::new(&fallback_config);

    // Retries stay bounded by a hard cap and the configured turn limit so a
    // provider that keeps returning a classified 400 cannot loop forever.
    // The budget itself is owned by `state` (see `TurnRetryState::new`).

    loop {
        // Monotonic attempt counter: advances on tool turns and on retries,
        // so the iteration/budget guards also fire during a retry storm.
        let attempt_count = state.attempt_count(turn_count);
        // ── Event-channel liveness ──
        // The consumer may have dropped the receiver (client crash, closed
        // terminal, gateway restart). Every send below is best-effort
        // (`let _ = ...`), so without this check the loop would keep making
        // billed model calls and running file-mutating tools that nobody
        // will ever see, until a budget trips (issue #414 defect 3).
        if tx.is_closed() {
            warn!(
                "[query_loop] event channel closed by consumer — stopping before turn {}",
                turn_id_counter + 1
            );
            // Keep the history API-legal for the next query (mirrors abort).
            let fixed = crate::engine::cleanup_orphan_tool_uses(messages);
            if fixed > 0 {
                debug!(
                    "Cleaned up {} orphan tool_use block(s) after channel close",
                    fixed
                );
            }
            record_query_trajectory(
                &config,
                &traj_prompt,
                std::mem::take(&mut traj_actions),
                crate::engine::evolution::TrajectoryOutcome::Aborted,
                start_time.elapsed().as_millis() as u64,
                pending_nudge.take(),
            )
            .await;
            return;
        }

        // Emit TurnStart immediately — user sees "Turn N" without any delay
        turn_id_counter += 1;
        turn_start_time = std::time::Instant::now();
        turn_tool_count = 0;
        turn_input_tokens_at_start = total_usage.input_tokens;
        turn_output_tokens_at_start = total_usage.output_tokens;
        let _ = tx
            .send(EngineEvent::TurnStart {
                turn_id: turn_id_counter,
                parent_turn_id: config.parent_turn_id,
                agent_label: config.agent_label.clone(),
            })
            .await;

        // Check abort (after TurnStart so CLI can handle unmatched TurnStart)
        if config.is_aborted() {
            // Clean up any orphan tool_use blocks before returning, so the
            // message history stays API-legal for the next query.
            let fixed = crate::engine::cleanup_orphan_tool_uses(messages);
            if fixed > 0 {
                debug!("Cleaned up {} orphan tool_use block(s) after abort", fixed);
            }
            record_query_trajectory(
                &config,
                &traj_prompt,
                std::mem::take(&mut traj_actions),
                crate::engine::evolution::TrajectoryOutcome::Aborted,
                start_time.elapsed().as_millis() as u64,
                pending_nudge.take(),
            )
            .await;
            send_terminal_result(
                &tx,
                start_time,
                &cost_tracker,
                total_usage,
                turn_count,
                QueryStatus::Aborted,
                None,
                None,
                None,
            )
            .await;
            return;
        }

        // ── Cost/token budget enforcement ──
        if let Some(err) = check_query_resource_budget(
            messages,
            &tx,
            &config,
            &cost_tracker,
            &total_usage,
            attempt_count,
            &mut state,
        )
        .await
        {
            let _ = tx.send(EngineEvent::Error(err.clone())).await;
            record_query_trajectory(
                &config,
                &traj_prompt,
                std::mem::take(&mut traj_actions),
                crate::engine::evolution::TrajectoryOutcome::Error {
                    code: err.code.clone(),
                    message: err.message.clone(),
                },
                start_time.elapsed().as_millis() as u64,
                pending_nudge.take(),
            )
            .await;
            send_terminal_result(
                &tx,
                start_time,
                &cost_tracker,
                total_usage,
                turn_count,
                QueryStatus::Error,
                Some(err),
                None,
                None,
            )
            .await;
            return;
        }

        // ── Git info refresh (non-blocking after first turn) ──
        // First turn or every 10th turn: refresh git info.
        // Other turns: use cached value to save ~30-50ms on TTFB.
        if turn_count == 0 || turn_count.is_multiple_of(10) {
            if let Some(fresh_git) = get_git_info_async(&config.cwd).await {
                config.git_info = Some(fresh_git);
            }
        }

        // ── Iteration budget pressure gradient (70% warn → 90% urgent → 100% grace call) ──
        if let Some(max) = config.max_turns {
            let (warn_70, warn_90) = state.iteration_warnings(attempt_count, max);
            inject_iteration_budget_warnings(messages, warn_70, warn_90);
        }

        // 100%: Grace call — allow exactly one more API call for final summary
        if let Some(max) = config.max_turns {
            if attempt_count >= max {
                // Don't return immediately — let the loop continue for ONE final API call
                // The loop will exit after this because the model won't produce tool_use blocks
                // when told to produce a final answer.
                // If the model still tries tool_use, the next iteration will hit >= max again
                // and we return MaxTurns.
                if attempt_count > max {
                    // Safety: second time hitting the limit, hard stop
                    record_query_trajectory(
                        &config,
                        &traj_prompt,
                        std::mem::take(&mut traj_actions),
                        crate::engine::evolution::TrajectoryOutcome::MaxTurns,
                        start_time.elapsed().as_millis() as u64,
                        pending_nudge.take(),
                    )
                    .await;
                    send_terminal_result(
                        &tx,
                        start_time,
                        &cost_tracker,
                        total_usage,
                        turn_count,
                        QueryStatus::MaxTurns,
                        None,
                        None,
                        None,
                    )
                    .await;
                    return;
                }
                // First time hitting limit: inject final-answer instruction and
                // let one more API call happen. The injection is flag-guarded
                // like the 70%/90% warnings: turn_count only advances after a
                // *tool* turn, so a 429/5xx retry (`ApiCallOutcome::Retry =>
                // continue`) re-enters this block at the same turn_count and
                // would otherwise append a duplicate user message on every
                // retry (issue #414 defect 2).
                if state.should_inject_exhaustion(attempt_count, max) {
                    inject_iteration_budget_exhaustion(messages, attempt_count, max);
                }
            }
        }

        // ── Micro-compact: clear old, large tool results (config knobs) ──
        micro_compact(messages, config.micro_compact);

        // ── Multi-level budget check ──
        // Use pre-computed budget from submit_message_with_attachments on first turn
        // to avoid redundant lock + tiktoken estimation.
        let (budget_status, current_tokens) =
            compute_token_budget(messages, turn_count, &mut config).await;
        enforce_token_budget(messages, &tx, &mut config, budget_status, current_tokens).await;

        // Call LLM API (streaming) with rate-limit fallback handling and timeout
        let stream = match call_api_with_fallback(
            messages,
            &tx,
            &mut config,
            &mut fallback_controller,
            current_tokens,
        )
        .await
        {
            ApiCallOutcome::Stream(s) => {
                // Record actual model that served the turn (including fallbacks) (#925).
                config.model = fallback_controller.current_model().to_string();
                // Healthy response resets retry streak so unrelated transients don't compound.
                state.observe(StreamOutcome::ApiStream);
                s
            }
            ApiCallOutcome::Retry => {
                if let LoopAction::Stop { reason } = state.observe(StreamOutcome::ApiRetry) {
                    let err = EngineError {
                        code: reason.to_string(),
                        message: format!(
                            "API retry limit reached after {} retries (limit {}); stopping to avoid an unbounded retry loop",
                            state.retry_attempts(), state.retry_budget()
                        ),
                        details: None,
                    };
                    let _ = tx.send(EngineEvent::Error(err.clone())).await;
                    record_query_trajectory(
                        &config,
                        &traj_prompt,
                        std::mem::take(&mut traj_actions),
                        crate::engine::evolution::TrajectoryOutcome::Error {
                            code: err.code.clone(),
                            message: err.message.clone(),
                        },
                        start_time.elapsed().as_millis() as u64,
                        pending_nudge.take(),
                    )
                    .await;
                    send_terminal_result(
                        &tx,
                        start_time,
                        &cost_tracker,
                        total_usage,
                        turn_count,
                        QueryStatus::Error,
                        Some(err),
                        None,
                        None,
                    )
                    .await;
                    return;
                }
                // `ApiRetry` yields `Retry { delay_ms: 0 }`: re-enter at once.
                continue;
            }
            ApiCallOutcome::Fatal(err) => {
                // Record the failed query so evolution/rating sees it too.
                record_query_trajectory(
                    &config,
                    &traj_prompt,
                    std::mem::take(&mut traj_actions),
                    crate::engine::evolution::TrajectoryOutcome::Error {
                        code: err.code.clone(),
                        message: err.message.clone(),
                    },
                    start_time.elapsed().as_millis() as u64,
                    pending_nudge.take(),
                )
                .await;
                // Terminal Result mirroring the Error event — downstream
                // layers key off Result to report failure (an Error event
                // alone used to end the turn as an empty success).
                send_terminal_result(
                    &tx,
                    start_time,
                    &cost_tracker,
                    total_usage,
                    turn_count,
                    QueryStatus::Error,
                    Some(err),
                    None,
                    None,
                )
                .await;
                return;
            }
        };

        // Process SSE stream events, accumulating content blocks. The same
        // timeout budget that bounds header acquisition also bounds the body
        // stream: a provider that accepts the connection and then stalls must
        // not wedge the turn forever (issue #437).
        let timeout_secs = if config.api_timeout_secs > 0 {
            config.api_timeout_secs
        } else {
            crate::engine::failover::API_CALL_TIMEOUT_SECS
        };
        let ingest_result = tokio::time::timeout(
            std::time::Duration::from_secs(timeout_secs),
            ingest_stream_events(
                stream,
                messages,
                &tx,
                &config,
                &mut total_usage,
                &mut cost_tracker,
                turn_count,
                start_time,
            ),
        )
        .await;
        let turn = match ingest_result {
            Err(_) => {
                // One-shot turn timeout: terminal, never retried.
                state.observe(StreamOutcome::Timeout);
                // Match the stream-error path: drop the user message if no
                // assistant content was produced, so a later retry does not
                // send a duplicate turn (issue #437). A tool-result turn is
                // never dropped — the model still needs those results (#637).
                if let Some(last) = messages.last() {
                    if matches!(&last.content, MessageContent::User { .. })
                        && !crate::engine::failover::is_tool_result_turn(last)
                    {
                        messages.pop();
                    }
                }
                let err = EngineError {
                    code: "stream_timeout".to_string(),
                    message: format!("Stream body timed out after {timeout_secs}s"),
                    details: None,
                };
                let _ = tx.send(EngineEvent::Error(err.clone())).await;
                record_query_trajectory(
                    &config,
                    &traj_prompt,
                    std::mem::take(&mut traj_actions),
                    crate::engine::evolution::TrajectoryOutcome::Error {
                        code: err.code.clone(),
                        message: err.message.clone(),
                    },
                    start_time.elapsed().as_millis() as u64,
                    pending_nudge.take(),
                )
                .await;
                send_terminal_result(
                    &tx,
                    start_time,
                    &cost_tracker,
                    total_usage,
                    turn_count,
                    QueryStatus::Error,
                    Some(err),
                    None,
                    None,
                )
                .await;
                return;
            }
            Ok(StreamIngest::Continue(turn)) => {
                // A complete turn clears the truncated-stream streak.
                state.observe(StreamOutcome::Complete);
                turn
            }
            Ok(StreamIngest::RetryableError(err)) => {
                // If part of the answer already reached the client, retrying
                // would stream a second, complete answer after the partial
                // one instead of replacing it. Fail honestly so the user can
                // decide to retry (#560).
                let partial_output = err
                    .details
                    .as_ref()
                    .and_then(|d| d.get("partial_output"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let action = state.observe(StreamOutcome::Truncated { partial_output });
                if let LoopAction::Stop { .. } = action {
                    let _ = tx.send(EngineEvent::Error(err.clone())).await;
                    record_query_trajectory(
                        &config,
                        &traj_prompt,
                        std::mem::take(&mut traj_actions),
                        crate::engine::evolution::TrajectoryOutcome::Error {
                            code: err.code.clone(),
                            message: err.message.clone(),
                        },
                        start_time.elapsed().as_millis() as u64,
                        pending_nudge.take(),
                    )
                    .await;
                    send_terminal_result(
                        &tx,
                        start_time,
                        &cost_tracker,
                        total_usage,
                        turn_count,
                        QueryStatus::Error,
                        Some(err),
                        None,
                        None,
                    )
                    .await;
                    return;
                }
                let count = state.truncated_stream_retries();
                warn!(
                    "Truncated stream (attempt {}/{}): {}, retrying...",
                    count, MAX_TRUNCATED_STREAM_RETRIES, err.message
                );
                let _ = tx
                    .send(EngineEvent::Progress {
                        tool_use_id: String::new(),
                        data: serde_json::json!({"message": format!("Incomplete stream response, retrying ({}/{})", count, MAX_TRUNCATED_STREAM_RETRIES)}),
                    })
                    .await;
                apply_retry_delay(action).await;
                continue;
            }
            Ok(StreamIngest::Aborted) => {
                // Parity with the loop-top abort: record before returning.
                record_query_trajectory(
                    &config,
                    &traj_prompt,
                    std::mem::take(&mut traj_actions),
                    crate::engine::evolution::TrajectoryOutcome::Aborted,
                    start_time.elapsed().as_millis() as u64,
                    pending_nudge.take(),
                )
                .await;
                return;
            }
            Ok(StreamIngest::Fatal(err)) => {
                // Record the failed query so evolution/rating sees it too.
                record_query_trajectory(
                    &config,
                    &traj_prompt,
                    std::mem::take(&mut traj_actions),
                    crate::engine::evolution::TrajectoryOutcome::Error {
                        code: err.code.clone(),
                        message: err.message.clone(),
                    },
                    start_time.elapsed().as_millis() as u64,
                    pending_nudge.take(),
                )
                .await;
                // Terminal Result mirroring the Error event (see the
                // ApiCallOutcome::Fatal arm above).
                send_terminal_result(
                    &tx,
                    start_time,
                    &cost_tracker,
                    total_usage,
                    turn_count,
                    QueryStatus::Error,
                    Some(err),
                    None,
                    None,
                )
                .await;
                return;
            }
        };
        let IngestedTurn {
            content_blocks: assistant_content_blocks,
            stop_reason,
        } = turn;
        if !assistant_content_blocks.is_empty() {
            // A good turn clears both the empty-stream and overflow streaks.
            state.observe(StreamOutcome::Good);
        }

        // Append the assistant message to history now. Transcript/index writes
        // are deferred until after the empty-stream decision so a retried or
        // compacted turn leaves no phantom transcript row (issue #560).
        let assistant_msg = append_assistant_message(
            messages,
            &assistant_content_blocks,
            &stop_reason,
            &cost_tracker,
        );

        // Check for tool_use blocks
        let tool_uses = extract_tool_uses(&assistant_content_blocks);

        if tool_uses.is_empty() {
            // Check for context window exceeded — auto-compact and retry
            if stop_reason.as_deref() == Some("model_context_window_exceeded") {
                let action = state.observe(StreamOutcome::Overflow);
                if let LoopAction::Stop { reason } = action {
                    let err = EngineError {
                        code: reason.to_string(),
                        message: String::from(
                            "Context window still exceeded after repeated compactions",
                        ),
                        details: None,
                    };
                    let _ = tx.send(EngineEvent::Error(err.clone())).await;
                    record_query_trajectory(
                        &config,
                        &traj_prompt,
                        std::mem::take(&mut traj_actions),
                        crate::engine::evolution::TrajectoryOutcome::Error {
                            code: err.code.clone(),
                            message: err.message.clone(),
                        },
                        start_time.elapsed().as_millis() as u64,
                        pending_nudge.take(),
                    )
                    .await;
                    send_terminal_result(
                        &tx,
                        start_time,
                        &cost_tracker,
                        total_usage,
                        turn_count,
                        QueryStatus::Error,
                        Some(err),
                        None,
                        stop_reason,
                    )
                    .await;
                    return;
                }
                apply_retry_delay(action).await;
                context_overflow_compact(messages, &tx, &config).await;
                if let Some(ref sm) = config.session_memory {
                    sm.set_message_count(messages.len());
                }
                continue; // retry the query loop
            }

            // Genuinely empty stream: the turn ended with no content blocks
            // at all. Retry a couple of times (transient provider glitch),
            // then fail the query instead of reporting a silent success.
            if assistant_content_blocks.is_empty() {
                let action = state.observe(StreamOutcome::Empty);
                if let LoopAction::Retry { .. } = action {
                    let count = state.empty_stream_retries();
                    // Drop the empty assistant turn just recorded so the
                    // history stays clean for the retry.
                    if let Some(last) = messages.last() {
                        if matches!(&last.content, MessageContent::Assistant { .. }) {
                            messages.pop();
                        }
                    }
                    warn!(
                        "Empty stream from model (attempt {}/{}), retrying...",
                        count, MAX_EMPTY_STREAM_RETRIES
                    );
                    apply_retry_delay(action).await;
                    continue;
                }
                let err = EngineError {
                    code: "empty_stream".to_string(),
                    message: format!(
                        "Model returned an empty stream (no content) after {} retries",
                        state.empty_stream_retries()
                    ),
                    details: None,
                };
                let _ = tx.send(EngineEvent::Error(err.clone())).await;
                record_query_trajectory(
                    &config,
                    &traj_prompt,
                    std::mem::take(&mut traj_actions),
                    crate::engine::evolution::TrajectoryOutcome::Error {
                        code: err.code.clone(),
                        message: err.message.clone(),
                    },
                    start_time.elapsed().as_millis() as u64,
                    pending_nudge.take(),
                )
                .await;
                send_terminal_result(
                    &tx,
                    start_time,
                    &cost_tracker,
                    total_usage,
                    turn_count,
                    QueryStatus::Error,
                    Some(err),
                    None,
                    stop_reason,
                )
                .await;
                return;
            }

            // Promise-without-tool guard (see `apply_promise_nudge`). On a
            // firing, the pending record rides the NEXT turn's telemetry
            // row (#1058) — `retry_had_tool_call` is stamped there.
            if let Some(pending) = apply_promise_nudge(
                &mut state,
                messages,
                &config,
                &assistant_msg,
                &assistant_content_blocks,
                &mut transcript_writer,
                &cross_db,
                &tx,
                &cost_tracker,
                &total_usage,
                turn_count,
                query_started_at,
            )
            .await
            {
                pending_nudge = Some(pending);
                continue;
            }

            // No tools → query complete (see `finish_query_without_tools`).
            // `pending_nudge` stamps this text-only retry turn with the
            // guard firing it followed, retry_had_tool_call = false (#1058).
            finish_query_without_tools(
                &assistant_msg,
                &assistant_content_blocks,
                &config,
                &mut transcript_writer,
                &cross_db,
                &tx,
                &cost_tracker,
                total_usage,
                turn_id_counter,
                turn_start_time,
                turn_tool_count,
                turn_input_tokens_at_start,
                turn_output_tokens_at_start,
                &traj_prompt,
                &mut traj_actions,
                start_time,
                messages,
                turn_count,
                stop_reason,
                pending_nudge.take(),
            )
            .await;
            return;
        }

        // Execute the tool-call turn (events, tools, transcript, TurnEnd)
        record_assistant_turn(
            &assistant_msg,
            &assistant_content_blocks,
            &config,
            &mut transcript_writer,
            &cross_db,
            &tx,
            &cost_tracker,
            &total_usage,
        )
        .await;
        state.note_tool_turn_had_error(
            execute_tool_turn(
                messages,
                &tool_uses,
                &config,
                &tx,
                &mut transcript_writer,
                &total_usage,
                &mut traj_actions,
                turn_id_counter,
                turn_start_time,
                turn_input_tokens_at_start,
                turn_output_tokens_at_start,
                // This tool turn IS the guard's retry turn when one is
                // pending: stamp retry_had_tool_call = true (#1058).
                pending_nudge.take(),
            )
            .await,
        );

        turn_count += 1;

        maybe_spawn_session_memory_update(messages, &config);
    }
}

#[allow(clippy::too_many_arguments)]
/// Promise-without-tool guard for a text-only turn: when the situation —
/// not the reply wording — says work is pending (previous tool turn
/// failed, or a short first-turn reply to a non-question prompt), record
/// the turn, inject the one-shot correction, and return true so the
/// caller continues the loop instead of completing the query.
async fn apply_promise_nudge(
    state: &mut TurnRetryState,
    messages: &mut Vec<Message>,
    config: &QueryLoopConfig,
    assistant_msg: &Message,
    assistant_content_blocks: &[ContentBlock],
    transcript_writer: &mut Option<TranscriptWriter>,
    cross_db: &Option<Arc<crate::engine::cross_session_db::CrossSessionDb>>,
    tx: &mpsc::Sender<EngineEvent>,
    cost_tracker: &CostTracker,
    total_usage: &Usage,
    turn_count: u32,
    query_started_at: std::time::SystemTime,
) -> Option<crate::engine::telemetry::types::PromiseGuardRecord> {
    if config.tools.is_empty() {
        return None;
    }
    let assistant_text = extract_text(assistant_content_blocks);
    let text_chars = assistant_text
        .as_ref()
        .map(|t| t.chars().count())
        .unwrap_or(0);
    let user_text = last_user_message_text(messages);
    let user_is_question = user_text
        .as_deref()
        .is_some_and(|s| s.contains(QUESTION_CHARS));
    // Greeting-shaped openers are not stalls (#1056): a trivial user
    // prompt (or a short one answered with a question back) completes
    // in one turn without spending the one-shot nudge.
    let user_prompt_trivial = is_trivial_opener(user_text.as_deref(), assistant_text.as_deref());
    // Pending-work signal (#1059): consulted only on the mid-task path
    // (turn > 0, no prior error — the state decides). Gated on the same
    // short-reply bound the mid-task trigger requires, so a long final
    // answer never pays the todo-store read. Freshness-scoped (#1061):
    // a store untouched since this query started is another query's
    // leftovers and reads as Empty, never Items.
    let pending_work = if turn_count > 0 && text_chars <= MAX_FIRST_TURN_TEXT_CHARS {
        match crate::tools::builtins::TodoWriteTool::open_todo_count_written_since(
            &config.cwd,
            query_started_at,
        )
        .await
        {
            Some(0) => PendingWork::Empty,
            Some(n) => PendingWork::Items(n),
            None => PendingWork::Unavailable,
        }
    } else {
        PendingWork::NotApplicable
    };
    let trigger = state.decide_promise_nudge(
        true,
        turn_count == 0,
        user_is_question,
        user_prompt_trivial,
        text_chars,
        pending_work,
    )?;
    record_assistant_turn(
        assistant_msg,
        assistant_content_blocks,
        config,
        transcript_writer,
        cross_db,
        tx,
        cost_tracker,
        total_usage,
    )
    .await;
    inject_promise_without_tool_nudge(messages, trigger);
    // retry_had_tool_call is filled in by the retry turn's own recorder
    // (#1058): today it is the guard's *next* turn, which does not yet
    // exist — the loop stamps it when that turn is recorded.
    Some(crate::engine::telemetry::types::PromiseGuardRecord {
        trigger: trigger.as_str(),
        text_chars,
        user_is_question,
        retry_had_tool_call: false,
    })
}

#[allow(clippy::too_many_arguments)]
/// Record a tools-free final turn and emit the terminal Complete result:
/// TurnEnd, completed-turn telemetry, query trajectory, session-memory
/// update, and the terminal result event.
async fn finish_query_without_tools(
    assistant_msg: &Message,
    assistant_content_blocks: &[ContentBlock],
    config: &QueryLoopConfig,
    transcript_writer: &mut Option<TranscriptWriter>,
    cross_db: &Option<Arc<crate::engine::cross_session_db::CrossSessionDb>>,
    tx: &mpsc::Sender<EngineEvent>,
    cost_tracker: &CostTracker,
    total_usage: Usage,
    turn_id_counter: u32,
    turn_start_time: std::time::Instant,
    turn_tool_count: u32,
    turn_input_tokens_at_start: u64,
    turn_output_tokens_at_start: u64,
    traj_prompt: &str,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    start_time: std::time::Instant,
    messages: &[Message],
    turn_count: u32,
    stop_reason: Option<String>,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
) {
    record_assistant_turn(
        assistant_msg,
        assistant_content_blocks,
        config,
        transcript_writer,
        cross_db,
        tx,
        cost_tracker,
        &total_usage,
    )
    .await;
    let text = extract_text(assistant_content_blocks);
    // Emit TurnEnd for the final turn (no tools)
    let _ = tx
        .send(EngineEvent::TurnEnd {
            turn_id: turn_id_counter,
            duration_ms: turn_start_time.elapsed().as_millis() as u64,
            tool_count: turn_tool_count,
            input_tokens: total_usage
                .input_tokens
                .saturating_sub(turn_input_tokens_at_start),
            output_tokens: total_usage
                .output_tokens
                .saturating_sub(turn_output_tokens_at_start),
        })
        .await;
    match pending_nudge {
        Some(nudge) => {
            telemetry_record::record_completed_turn_with_nudge(
                config,
                turn_start_time,
                total_usage.input_tokens,
                turn_input_tokens_at_start,
                total_usage.output_tokens,
                turn_output_tokens_at_start,
                nudge,
            )
            .await;
        }
        None => {
            telemetry_record::record_completed_turn(
                config,
                turn_start_time,
                total_usage.input_tokens,
                turn_input_tokens_at_start,
                total_usage.output_tokens,
                turn_output_tokens_at_start,
            )
            .await;
        }
    }
    record_query_trajectory(
        config,
        traj_prompt,
        std::mem::take(traj_actions),
        crate::engine::evolution::TrajectoryOutcome::Completed {
            final_text_preview: text.clone().unwrap_or_default(),
        },
        start_time.elapsed().as_millis() as u64,
        None,
    )
    .await;
    maybe_spawn_session_memory_update(messages, config);
    send_terminal_result(
        tx,
        start_time,
        cost_tracker,
        total_usage,
        turn_count,
        QueryStatus::Complete,
        None,
        text,
        stop_reason,
    )
    .await;
}

/// Report newly crossed token/cost budget levels and decide whether the
/// resource budget needs a grace call, a hard stop, or no action.
async fn check_query_resource_budget(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
    cost_tracker: &CostTracker,
    total_usage: &Usage,
    turn_count: u32,
    state: &mut TurnRetryState,
) -> Option<EngineError> {
    let tokens_used = total_usage
        .input_tokens
        .saturating_add(total_usage.output_tokens);
    let cost_hit = config
        .max_budget_usd
        .is_some_and(|b| cost_tracker.current_query_cost() >= b);
    let token_hit = config.max_tokens_budget.is_some_and(|t| tokens_used >= t);

    if let Some(level) = config.max_tokens_budget.and_then(|b| {
        state.cross_budget_level(
            tokens_used.saturating_mul(100) / b.max(1),
            BudgetKind::Token,
        )
    }) {
        let message = format!(
            "Token budget warning: {}% used ({}/{} tokens)",
            level,
            tokens_used,
            config.max_tokens_budget.unwrap_or(0)
        );
        warn!("⚠ {message}");
        let _ = tx.send(EngineEvent::SystemWarning { message }).await;
    }
    if let Some(level) = config.max_budget_usd.filter(|b| *b > 0.0).and_then(|b| {
        let percent = (cost_tracker.current_query_cost() / b * 100.0) as u64;
        state.cross_budget_level(percent, BudgetKind::Cost)
    }) {
        let message = format!(
            "Cost budget warning: {}% used (${:.4} of ${:.4})",
            level,
            cost_tracker.current_query_cost(),
            config.max_budget_usd.unwrap_or(0.0)
        );
        warn!("⚠ {message}");
        let _ = tx.send(EngineEvent::SystemWarning { message }).await;
    }

    match state.observe_resource_budget(cost_hit, token_hit, turn_count) {
        BudgetAction::None => None,
        BudgetAction::Stop { reason } => {
            let which = if cost_hit && token_hit {
                "cost and token budgets"
            } else if cost_hit {
                "cost budget"
            } else {
                "token budget"
            };
            Some(EngineError {
                code: reason.to_string(),
                message: format!(
                    "Query {} reached: stopped after {} turn(s), ${:.4}, {} tokens",
                    which,
                    turn_count,
                    cost_tracker.current_query_cost(),
                    tokens_used
                ),
                details: None,
            })
        }
        BudgetAction::InjectGrace => {
            warn!(
                "⚠ Budget limit reached (${:.4}, {} tokens) — forcing final response",
                cost_tracker.current_query_cost(),
                tokens_used
            );
            messages.push(Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: Value::String(
                            "[System: Resource budget EXHAUSTED (cost/token limit). You MUST produce your final response NOW. Do NOT use any tools. Structure the final response as a HANDOFF for the next agent: (1) every file you created or modified, (2) the exact remaining steps to complete the task, (3) findings the next agent must not lose.]"
                                .to_string(),
                        ),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            });
            None
        }
    }
}

/// Push the 100% grace message. The once-per-query guard lives in
/// `TurnRetryState::should_inject_exhaustion`: API retries can re-enter this
/// branch at the same `attempt_count` (issue #414 defect 2).
fn inject_iteration_budget_exhaustion(
    messages: &mut Vec<Message>,
    turn_count: u32,
    max_turns: u32,
) {
    warn!(
        "⚠ Iteration budget reached ({}/{}) — forcing final response",
        turn_count, max_turns
    );
    messages.push(Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(
                    "[System: Iteration budget EXHAUSTED. You MUST produce your final response NOW. Do NOT use any tools. Structure the final response as a HANDOFF: (1) files you created or modified, (2) the exact remaining steps, (3) findings that must not be lost.]".to_string()
                ),
            },
            is_meta: false,
            tool_use_result: None,
        },
    });
}

/// Question marks across scripts, for the promise guard's structural
/// question/opener shapes (#1056).
const QUESTION_CHARS: [char; 4] = ['?', '？', '؟', '‽'];

/// Text of the most recent genuine user message, if any. Tool-result
/// user turns and meta (injected-reminder) messages are skipped, and
/// both content shapes count: plain strings and text-block arrays
/// (the same shapes `is_user_text_turn` accepts in `api_builder`).
fn last_user_message_text(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        let MessageContent::User {
            message,
            is_meta,
            tool_use_result,
        } = &msg.content
        else {
            continue;
        };
        if *is_meta || tool_use_result.is_some() {
            continue;
        }
        match &message.content {
            Value::String(s) => return Some(s.clone()),
            Value::Array(blocks) => {
                // A tool_result block makes this a tool continuation,
                // not a genuine user turn — keep scanning.
                if blocks
                    .iter()
                    .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result"))
                {
                    continue;
                }
                let text: String = blocks
                    .iter()
                    .filter_map(|b| {
                        (b.get("type").and_then(|t| t.as_str()) == Some("text"))
                            .then(|| b.get("text").and_then(|t| t.as_str()))
                            .flatten()
                    })
                    .collect();
                return Some(text);
            }
            _ => continue,
        }
    }
    None
}

/// Trailing characters that may follow a terminal question mark
/// without changing the reply's shape (#1074): closers, quotes, and
/// emoji/pictographs (including variation selectors, ZWJ sequences
/// and skin-tone modifiers, which live in the pictograph ranges).
fn is_question_trailer(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '’' | '”' | '»' | '›' | ')' | ']' | '}' | '>' | '*' | '_' | '`'
    ) || ('\u{1F000}'..='\u{1FAFF}').contains(&c)
        || ('\u{2600}'..='\u{27BF}').contains(&c)
        || matches!(c, '\u{FE0F}' | '\u{200D}' | '\u{20E3}')
}

/// True when `reply` ends with a question mark, allowing trailing
/// closers/emoji/quotes and `?!`/`!?` sequences after it (#1074):
/// "How can I help? 😊", "…today?!", "…today?”" all count, while a
/// bare exclamation ("Ready when you are!") does not.
fn reply_ends_with_question(reply: &str) -> bool {
    let mut reversed = reply.trim_end().chars().rev();
    loop {
        match reversed.next() {
            None => return false,
            Some(c) if QUESTION_CHARS.contains(&c) => return true,
            Some('!') => continue,
            Some(c) if c.is_whitespace() || is_question_trailer(c) => continue,
            Some(_) => return false,
        }
    }
}

/// True when the exchange is a trivial opener rather than a task
/// (#1056): the user prompt is ultra-short (`hi`, `hey`, `你好`), or
/// short and answered with a question back ("Hello! How can I help
/// you today?"). Structural only — prompt/reply lengths and terminal
/// punctuation, never reply wording — so it works in any language.
/// Terse task prompts (`run tests`, `fix the parser`) stay non-trivial:
/// the first is over the ultra-short bound, the second is not answered
/// with a question.
fn is_trivial_opener(user_text: Option<&str>, reply_text: Option<&str>) -> bool {
    let Some(user) = user_text else {
        return false;
    };
    let user_chars = user.trim().chars().count();
    if user_chars <= 8 {
        return true;
    }
    user_chars <= 32 && reply_text.is_some_and(reply_ends_with_question)
}

/// Push the one-shot correction for a text-only turn that promised action
/// ("I'll investigate…") without any tool call. The query loop would
/// otherwise read that turn as completion and the user has to spend a
/// turn saying "continue" to get the work done. The error-followup
/// trigger asserts the failed call directly; the heuristic triggers
/// (first-turn, mid-task) use softer wording that does not presume the
/// reply promised work (#1056) and leaves the model a final-answer exit.
fn inject_promise_without_tool_nudge(messages: &mut Vec<Message>, trigger: PromiseNudgeTrigger) {
    warn!("Text-only turn promised action without a tool call — nudging into execution");
    let text = match trigger {
        PromiseNudgeTrigger::Error => "[System: Your last message said you would do the work, but it contained no tool call, so nothing was executed. Make the tool call now in this response. If a previous tool call failed, fix its inputs and call it again instead of describing the failure.]",
        PromiseNudgeTrigger::FirstTurn | PromiseNudgeTrigger::MidTaskPending => "[System: Your last message contained no tool call, so nothing was executed. If you intended to take action, make the tool call now in this response instead of describing it. If the work is already complete, answer with the final result.]",
    };
    messages.push(Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    });
}

/// Push the 70%/90% iteration warnings selected by `TurnRetryState`.
fn inject_iteration_budget_warnings(messages: &mut Vec<Message>, warn_70: bool, warn_90: bool) {
    if warn_70 {
        messages.push(Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(
                        "[System: Iteration budget at 70%. Prioritize wrapping up the current task.]".to_string()
                    ),
                },
                is_meta: false,
                tool_use_result: None,
            },
        });
    }
    if warn_90 {
        messages.push(Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(
                        "[System: Iteration budget at 90% (CRITICAL). You must produce a final answer now. Do NOT start new sub-tasks.]".to_string()
                    ),
                },
                is_meta: false,
                tool_use_result: None,
            },
        });
    }
}

/// Compute the current token-budget status, preferring the pre-computed
/// budget on the first turn to avoid a redundant lock + tiktoken estimate.
async fn compute_token_budget(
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
/// (session-memory first, then API compaction) on `Blocking`/`Compact`.
async fn enforce_token_budget(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &mut QueryLoopConfig,
    budget_status: BudgetStatus,
    current_tokens: u64,
) {
    match budget_status {
        BudgetStatus::Warning => {
            warn!(
                "Token budget warning: {} tokens (approaching limit)",
                current_tokens
            );
        }
        BudgetStatus::Blocking | BudgetStatus::Compact if messages.len() > 5 => {
            info!(
                "Token budget {} ({} tokens), auto-compacting mid-loop",
                if budget_status == BudgetStatus::Blocking {
                    "BLOCKING"
                } else {
                    "compact"
                },
                current_tokens
            );
            let _ = tx.send(EngineEvent::Progress {
                tool_use_id: String::new(),
                data: serde_json::json!({"message": format!("Context approaching limit ({} est. tokens), compacting...", current_tokens)}),
            }).await;

            // Circuit breaker: skip compact after too many consecutive failures.
            if config.compact_fail_count >= crate::engine::failover::MAX_COMPACT_FAILURES {
                warn!(
                    "Compact circuit breaker: {} consecutive failures, skipping",
                    config.compact_fail_count
                );
            } else {
                // Try session_memory_compact first (no API call needed).
                let tokens_before = estimate_tokens(messages);
                let session_ok = config
                    .session_memory
                    .as_ref()
                    .is_some_and(|sm| session_memory_compact(messages, &sm.get()));

                if !session_ok {
                    let keep = adaptive_keep_recent(&config.adaptive_compact);
                    match compact_messages(messages, tx.clone(), &*config, keep).await {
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
                        }
                        Err(e) => {
                            warn!(
                                "Mid-loop auto-compact failed: {}, continuing anyway",
                                e.message
                            );
                            config.compact_fail_count += 1;
                        }
                    }
                } else {
                    if let Some(ref sm) = config.session_memory {
                        sm.set_message_count(messages.len());
                    }
                    record_compact_feedback(&mut config.adaptive_compact, messages, tokens_before);
                    config.compact_fail_count = 0;
                }
            }
        }
        _ => {} // Normal
    }
}

pub use crate::engine::failover::{call_api_with_fallback, ApiCallOutcome};

pub use crate::engine::stream_ingest::{ingest_stream_events, IngestedTurn, StreamIngest};

/// Build the assistant message and append it to history. Transcript and index
/// writes are deferred to `record_assistant_turn` until the turn is kept.
fn append_assistant_message(
    messages: &mut Vec<Message>,
    assistant_content_blocks: &[ContentBlock],
    stop_reason: &Option<String>,
    cost_tracker: &CostTracker,
) -> Message {
    let assistant_msg = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: assistant_content_blocks.to_vec(),
                stop_reason: stop_reason.clone(),
                usage: None,
            },
            cost_usd: cost_tracker.current_query_cost(),
            duration_ms: 0,
        },
    };
    messages.push(assistant_msg.clone());
    assistant_msg
}

/// Write transcript + cross-session index entries and emit StateUpdate for an
/// assistant turn that is being kept in history.
#[allow(clippy::too_many_arguments)]
async fn record_assistant_turn(
    assistant_msg: &Message,
    assistant_content_blocks: &[ContentBlock],
    config: &QueryLoopConfig,
    transcript_writer: &mut Option<TranscriptWriter>,
    cross_db: &Option<Arc<crate::engine::cross_session_db::CrossSessionDb>>,
    tx: &mpsc::Sender<EngineEvent>,
    cost_tracker: &CostTracker,
    total_usage: &Usage,
) {
    // Write assistant message to transcript, deriving the type from its shape.
    if let Some(entry_type) = transcript_entry_type(&assistant_msg.content) {
        append_transcript(
            &mut *transcript_writer,
            &TranscriptEntry {
                timestamp: assistant_msg.timestamp.clone(),
                entry_type,
                data: serde_json::to_value(assistant_msg).unwrap_or_default(),
            },
        )
        .await;
    }
    // Index assistant text for cross-session search
    if let (Some(ref db), Some(ref sid)) = (cross_db, &config.session_id) {
        let text: String = assistant_content_blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            let db = Arc::clone(db);
            let sid = sid.clone();
            let timestamp = assistant_msg.timestamp.clone();
            if let Err(e) = await_index_task(tokio::task::spawn_blocking(move || {
                db.index_message(&sid, "assistant", &text, &timestamp)
            }))
            .await
            {
                warn!(
                    "[cross-session] WARNING: assistant message not indexed: {}",
                    e
                );
            }
        }
    }

    // Push cost data to CLI via StateUpdate
    let _ = tx
        .send(EngineEvent::StateUpdate {
            patch: serde_json::json!({
                "total_cost_usd": cost_tracker.total_cost(),
                "current_query_cost_usd": cost_tracker.current_query_cost(),
                "usage": {
                    "input_tokens": total_usage.input_tokens,
                    "output_tokens": total_usage.output_tokens,
                    "cache_creation_input_tokens": total_usage.cache_creation_input_tokens,
                    "cache_read_input_tokens": total_usage.cache_read_input_tokens,
                }
            }),
        })
        .await;
}

#[allow(clippy::too_many_arguments)]
/// Execute one tool-call turn: emit ToolUse events, run the tools, emit
/// ToolResult events, append the tool-result message, and emit TurnEnd.
/// Returns true when any tool result in the turn was an error.
async fn execute_tool_turn(
    messages: &mut Vec<Message>,
    tool_uses: &[ToolUseRequest],
    config: &QueryLoopConfig,
    tx: &mpsc::Sender<EngineEvent>,
    transcript_writer: &mut Option<TranscriptWriter>,
    total_usage: &Usage,
    traj_actions: &mut Vec<crate::engine::evolution::TrajectoryAction>,
    turn_id_counter: u32,
    turn_start_time: std::time::Instant,
    turn_input_tokens_at_start: u64,
    turn_output_tokens_at_start: u64,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
) -> bool {
    let mut turn_tool_count: u32 = 0;

    // Emit ToolUse events
    for tu in tool_uses {
        turn_tool_count += 1;
        let _ = tx
            .send(EngineEvent::ToolUse {
                tool_name: tu.name.clone(),
                input: tu.input.clone(),
                tool_use_id: tu.id.clone(),
            })
            .await;

        // Write tool use to transcript
        append_transcript(
            &mut *transcript_writer,
            &TranscriptEntry {
                timestamp: chrono::Utc::now().to_rfc3339(),
                entry_type: TranscriptEntryType::ToolUse,
                data: serde_json::json!({
                    "tool_name": tu.name,
                    "input": tu.input,
                    "tool_use_id": tu.id,
                }),
            },
        )
        .await;
    }

    // Execute tools using the executor
    let tool_context = ToolContext {
        cwd: config.cwd.clone(),
        model: config.model.clone(),
        abort_signal: Arc::new(config.abort_rx.clone()),
        file_cache: config.file_cache.as_ref().map(Arc::clone),
        tool_result_store: config.tool_result_store.as_ref().map(Arc::clone),
        context_window: config.context_window,
        auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        caller_node_urn: None,
    };
    let progress = NoopProgressSender;
    // With a permission bridge, mutating tools prompt the user instead of
    // failing closed; the PermissionRequest event rides the same `tx`.
    let permission_channels =
        config
            .permission
            .as_ref()
            .map(|p| crate::tools::executor::PermissionChannels {
                bridge: p.clone(),
                event_tx: tx.clone(),
            });
    let measured_results = execute_tools_measured(
        &config.tools,
        tool_uses,
        &tool_context,
        &progress,
        permission_channels.as_ref(),
        Some(&config.tool_health),
    )
    .await;
    let tool_calls: Vec<ToolCallRecord> = measured_results.iter().map(|m| m.to_record()).collect();
    let shell_usage_entries =
        telemetry_record::collect_shell_usage_entries(tool_uses, config.telemetry.as_deref());
    let timed_out_flags: Vec<bool> = measured_results.iter().map(|m| m.timed_out).collect();
    let tool_results: Vec<_> = measured_results.into_iter().map(|m| m.result).collect();

    // Emit ToolResult events
    for result in &tool_results {
        let _ = tx
            .send(EngineEvent::ToolResult {
                tool_use_id: result.tool_use_id.clone(),
                output: result.output.clone(),
                is_error: result.is_error,
            })
            .await;

        // Write tool result to transcript
        append_transcript(
            &mut *transcript_writer,
            &TranscriptEntry {
                timestamp: chrono::Utc::now().to_rfc3339(),
                entry_type: TranscriptEntryType::ToolResult,
                data: serde_json::json!({
                    "tool_use_id": result.tool_use_id,
                    "output": result.output,
                    "is_error": result.is_error,
                }),
            },
        )
        .await;
    }

    // Feed the shared tool-health tracker. Aborts and health-blocked refusals
    // are turn/health state, not tool faults, and unknown-tool results never
    // accrue records under the misspelled name the model sent. The unknown-name
    // scan stays on the error path only (success short-circuits it).
    for (res, timed_out) in tool_results.iter().zip(timed_out_flags) {
        let is_known_tool = !res.is_error || config.tools.iter().any(|t| t.name() == res.tool_name);
        telemetry_record::record_health(&config.tool_health, res, timed_out, is_known_tool);
    }

    // Sticky deferred activation: any invoked deferred tool, and any
    // deferred tool surfaced by tool search, carries its full input schema
    // on the NEXT request of this query (activation is the point where the
    // model showed interest — including error results, which are exactly
    // when the schema is needed to retry).
    for res in &tool_results {
        if res.tool_name == "ToolSearchTool" {
            if let Some(matches) = res.output.get("matches").and_then(Value::as_array) {
                for m in matches {
                    if let Some(n) = m.get("name").and_then(Value::as_str) {
                        if config
                            .tools
                            .iter()
                            .any(|t| t.name() == n && t.is_deferred())
                        {
                            config
                                .expanded_tools
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(n.to_string());
                        }
                    }
                }
            }
        } else if config
            .tools
            .iter()
            .any(|t| t.name() == res.tool_name && t.is_deferred())
        {
            config
                .expanded_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(res.tool_name.clone());
        }
    }

    // Feed skill-outcome stats to the evolution engine: every named Skill
    // load is one data point for the improvement cycle (success = the skill
    // file was found and loaded). Best-effort; never blocks the turn.
    if let Some(evolution) = config.evolution.as_ref() {
        for res in &tool_results {
            if res.tool_name != "Skill" {
                continue;
            }
            let skill_name = tool_uses
                .iter()
                .find(|tu| tu.id == res.tool_use_id)
                .and_then(|tu| tu.input.get("skill").and_then(|v| v.as_str()))
                .unwrap_or("");
            if skill_name.is_empty() || skill_name == "__list__" {
                continue;
            }
            evolution
                .record_skill_outcome(skill_name, !res.is_error)
                .await;
        }
    }

    let had_error = tool_results.iter().any(|r| r.is_error);

    // Collect per-tool actions for the query trajectory.
    //
    // Secrets are masked **before** the 300-char truncation: truncating first
    // can cut a token below the recognisable length (e.g. an `sk-…` key to 15
    // chars), which would slip a partial credential past every pattern and onto
    // disk. Masking is `security::redact_secrets` — the single redaction
    // routine, shared with the export pass (see the evolution module header for
    // why paths are stripped only on export).
    for res in &tool_results {
        let input = tool_uses
            .iter()
            .find(|tu| tu.id == res.tool_use_id)
            .map(|tu| &tu.input);
        traj_actions.push(crate::engine::evolution::TrajectoryAction {
            tool_name: res.tool_name.clone(),
            input_summary: trajectory_summary(input),
            output_summary: trajectory_summary(Some(&res.output)),
            is_error: res.is_error,
        });
    }

    // Build tool result user message and append to messages
    let tool_result_msg = build_tool_result_message(&tool_results);
    messages.push(tool_result_msg);

    // Emit TurnEnd after tool results are processed
    let _ = tx
        .send(EngineEvent::TurnEnd {
            turn_id: turn_id_counter,
            duration_ms: turn_start_time.elapsed().as_millis() as u64,
            tool_count: turn_tool_count,
            input_tokens: total_usage
                .input_tokens
                .saturating_sub(turn_input_tokens_at_start),
            output_tokens: total_usage
                .output_tokens
                .saturating_sub(turn_output_tokens_at_start),
        })
        .await;

    telemetry_record::record_shell_usage(config, shell_usage_entries).await;

    match pending_nudge {
        Some(mut nudge) => {
            // This turn carried tool calls by construction — it IS the
            // guard's retry turn (#1058 acceptance 1/3), so the outcome
            // is stamped true here, not at fire time.
            nudge.retry_had_tool_call = true;
            telemetry_record::record_turn_with_nudge(
                config,
                turn_start_time.elapsed().as_millis() as u64,
                total_usage
                    .input_tokens
                    .saturating_sub(turn_input_tokens_at_start),
                total_usage
                    .output_tokens
                    .saturating_sub(turn_output_tokens_at_start),
                TurnOutcome::Completed,
                None,
                tool_calls,
                nudge,
            )
            .await;
        }
        None => {
            telemetry_record::record_turn(
                config,
                turn_start_time.elapsed().as_millis() as u64,
                total_usage
                    .input_tokens
                    .saturating_sub(turn_input_tokens_at_start),
                total_usage
                    .output_tokens
                    .saturating_sub(turn_output_tokens_at_start),
                TurnOutcome::Completed,
                None,
                tool_calls,
            )
            .await;
        }
    }

    had_error
}

use crate::engine::session_memory_bg::maybe_spawn_session_memory_update;
pub use crate::engine::session_memory_bg::update_session_memory_background;

use crate::engine::compact::{adaptive_keep_recent, record_compact_feedback};
pub use crate::engine::compact::{
    adjust_compact_split, compact_messages, context_overflow_compact, micro_compact,
    reactive_compact, session_memory_compact, tail_chars,
};

/// Turn a JSON payload into a trajectory action summary: secret-masked, then
/// capped at 300 chars.
///
/// **The order matters.** Truncating first can cut a credential below the
/// length its pattern requires (`sk-` needs 16 chars of key material), which
/// would let a partial token through every redaction rule and onto disk — so
/// masking runs first and the cap is applied to the already-masked text.
fn trajectory_summary(value: Option<&Value>) -> String {
    let raw = value
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_default();
    crate::engine::security::redact_secrets(&raw)
        .chars()
        .take(300)
        .collect()
}

/// Record the whole query as one trajectory (best-effort; no-op when no
/// evolution engine is attached). Actions are collected across tool turns.
///
/// Runs that used no tools are skipped — nothing happened, so there is no
/// training signal, only file growth. Outcomes are never filtered: an
/// `Aborted` run that did use tools is still diagnostic and is still recorded.
/// The prompt preview is secret-masked before the 500-char cap, for the same
/// truncation reason as the action summaries above.
///
/// Attribution (#382) is copied straight off the config, which is the only
/// place that knows whether this run is an ordinary session, a team
/// sub-agent or a background task.
pub(crate) async fn record_query_trajectory(
    config: &QueryLoopConfig,
    user_prompt: &str,
    actions: Vec<crate::engine::evolution::TrajectoryAction>,
    outcome: crate::engine::evolution::TrajectoryOutcome,
    duration_ms: u64,
    pending_nudge: Option<crate::engine::telemetry::types::PromiseGuardRecord>,
) {
    // A still-pending guard firing (#1058) flushes here when the retry
    // turn never produced a recordable turn — the terminal row carries
    // it with retry_had_tool_call = false. Completed outcomes skip this
    // (map_terminal_outcome → None): the retry turn already rode its own
    // completed row.
    match pending_nudge {
        Some(nudge) => {
            telemetry_record::record_terminal_outcome_with_nudge(
                config,
                &outcome,
                duration_ms,
                nudge,
            )
            .await;
        }
        None => telemetry_record::record_terminal_outcome(config, &outcome, duration_ms).await,
    }
    use crate::engine::evolution::{Trajectory, TRAJECTORY_SCHEMA_VERSION};
    let Some(evolution) = config.evolution.as_ref() else {
        return;
    };
    let tool_count = actions.len();
    if tool_count == 0 {
        return;
    }
    let prompt_preview: String = crate::engine::security::redact_secrets(user_prompt)
        .chars()
        .take(500)
        .collect();
    evolution
        .record_trajectory(Trajectory {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            cwd: config.cwd.to_string_lossy().to_string(),
            user_prompt: prompt_preview,
            assistant_actions: actions,
            outcome,
            tool_count,
            duration_ms,
            user_rating: None,
            schema_version: TRAJECTORY_SCHEMA_VERSION,
            agent_label: config.agent_label.clone(),
            parent_turn_id: config.parent_turn_id,
            session_id: config.session_id.clone(),
            team_id: config.team_id.clone(),
            task_id: config.task_id.clone(),
        })
        .await;
}

pub use crate::engine::tool_repair::{
    collect_tool_ids, strip_orphan_tool_result_blocks, validate_and_fix_tool_messages,
};

#[cfg(test)]
mod session_summary_tests;

#[cfg(test)]
mod adaptive_compact_tests;

#[cfg(test)]
mod context_hygiene_tests;

#[cfg(test)]
mod trajectory_summary_tests;

#[cfg(test)]
mod promise_guard_flush_tests;
#[cfg(test)]
mod turn_loop_control_tests;
