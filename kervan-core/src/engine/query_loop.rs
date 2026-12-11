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

pub(crate) mod telemetry_record;
mod turn_retry_state;

use turn_retry_state::{BudgetAction, BudgetKind, LoopAction, StreamOutcome, TurnRetryState};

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

    // Whether the most recently executed tool turn produced any error
    // result. The promise guard reads this to catch "explain the failure
    // instead of retrying" stalls without inspecting reply text.
    let mut prev_turn_had_error = false;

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

            // Promise-without-tool guard: a text-only turn that executed
            // nothing yet reads as completion forces the user to spend a
            // turn nudging. Give the model one corrected turn (one-shot,
            // see TurnRetryState) when the situation — not the reply
            // wording — says work is pending: either the previous tool
            // turn failed, or this is the query's first turn, the reply
            // is short, and the user did not ask a question. The turn is
            // recorded first so the transcript keeps the full exchange.
            if !config.tools.is_empty() {
                let text_chars = extract_text(&assistant_content_blocks)
                    .map(|t| t.chars().count())
                    .unwrap_or(0);
                let should_nudge = state.should_nudge_for_promise(
                    true,
                    turn_count == 0,
                    prev_turn_had_error,
                    last_user_message_is_question(messages),
                    text_chars,
                );
                if should_nudge {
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
                    inject_promise_without_tool_nudge(messages);
                    continue;
                }
            }

            // No tools → query complete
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
            let text = extract_text(&assistant_content_blocks);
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
            telemetry_record::record_completed_turn(
                &config,
                turn_start_time,
                total_usage.input_tokens,
                turn_input_tokens_at_start,
                total_usage.output_tokens,
                turn_output_tokens_at_start,
            )
            .await;
            record_query_trajectory(
                &config,
                &traj_prompt,
                std::mem::take(&mut traj_actions),
                crate::engine::evolution::TrajectoryOutcome::Completed {
                    final_text_preview: text.clone().unwrap_or_default(),
                },
                start_time.elapsed().as_millis() as u64,
            )
            .await;
            maybe_spawn_session_memory_update(messages, &config);
            send_terminal_result(
                &tx,
                start_time,
                &cost_tracker,
                total_usage,
                turn_count,
                QueryStatus::Complete,
                None,
                text,
                stop_reason,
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
        let actions_before = traj_actions.len();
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
        )
        .await;
        prev_turn_had_error = traj_actions[actions_before..].iter().any(|a| a.is_error);

        turn_count += 1;

        maybe_spawn_session_memory_update(messages, &config);
    }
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

/// True when the most recent genuine user message is phrased as a
/// question (any script's question mark). Used by the promise guard's
/// first-turn trigger: a short text-only reply to a question is a
/// legitimate answer, not a stall. Tool-result user turns and injected
/// system reminders are skipped.
fn last_user_message_is_question(messages: &[Message]) -> bool {
    for msg in messages.iter().rev() {
        if let MessageContent::User {
            message,
            tool_use_result: None,
            ..
        } = &msg.content
        {
            if let Value::String(s) = &message.content {
                return s.contains(['?', '？', '؟', '‽']);
            }
        }
    }
    false
}

/// Push the one-shot correction for a text-only turn that promised action
/// ("I'll investigate…") without any tool call. The query loop would
/// otherwise read that turn as completion and the user has to spend a
/// turn saying "continue" to get the work done.
fn inject_promise_without_tool_nudge(messages: &mut Vec<Message>) {
    warn!("Text-only turn promised action without a tool call — nudging into execution");
    messages.push(Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(
                    "[System: Your last message said you would do the work, but it contained no tool call, so nothing was executed. Make the tool call now in this response. If a previous tool call failed, fix its inputs and call it again instead of describing the failure.]"
                        .to_string(),
                ),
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
) {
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
) {
    telemetry_record::record_terminal_outcome(config, &outcome, duration_ms).await;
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
mod session_summary_tests {
    use super::*;

    #[test]
    fn test_tail_chars_short_input_passthrough() {
        assert_eq!(tail_chars("hello", 100), "hello");
        assert_eq!(tail_chars("", 10), "");
    }

    #[test]
    fn test_tail_chars_keeps_tail_and_marks_omission() {
        let text = "a".repeat(300);
        let out = tail_chars(&text, 100);
        assert!(out.starts_with("[...earlier conversation omitted...]\n"));
        let body = out.lines().nth(1).unwrap();
        assert_eq!(body.len(), 100);
        assert!(text.ends_with(body));
    }

    #[test]
    fn test_tail_chars_cuts_at_char_boundary() {
        // 'é' is two bytes; a naive byte cut would split it.
        let text = "é".repeat(150);
        let out = tail_chars(&text, 100);
        let body = out.lines().nth(1).unwrap();
        assert_eq!(body.chars().count(), 50);
        assert!(text.ends_with(body));
    }
}

#[cfg(test)]
mod adaptive_compact_tests {
    use super::*;
    use crate::engine::query_engine::{AdaptiveCompactTracker, CompactResult};

    #[test]
    fn initial_recommendation_matches_historical_default() {
        // The tracker starts at 10 — identical to the pre-adaptive hardcoded
        // KEEP_RECENT — so the first compact of a session is unchanged.
        let tracker = AdaptiveCompactTracker::new();
        assert_eq!(adaptive_keep_recent(&tracker), 10);
    }

    #[test]
    fn keep_recent_is_clamped_to_safe_band() {
        let mut tracker = AdaptiveCompactTracker::new();
        tracker.keep_recent = 2;
        assert_eq!(adaptive_keep_recent(&tracker), 8);
        tracker.keep_recent = 500;
        assert_eq!(adaptive_keep_recent(&tracker), 30);
    }

    #[test]
    fn good_compression_lets_tracker_shrink_keep() {
        // Sustained good compression + no repeated topics should trend the
        // tracker's keep_recent down (floor 8 via the policy clamp).
        let mut tracker = AdaptiveCompactTracker::new();
        for _ in 0..5 {
            tracker.record_compact(
                &CompactResult {
                    tokens_saved: 900,
                    summary_tokens: 0,
                    tokens_before: 1000,
                    tokens_after: 100,
                },
                false,
            );
        }
        assert!(tracker.recommended_keep_recent() < 10);
        assert_eq!(adaptive_keep_recent(&tracker), 8);
    }

    #[test]
    fn feedback_records_estimated_tokens() {
        let mut tracker = AdaptiveCompactTracker::new();
        // Empty message list -> tokens_after 0, all "before" tokens saved.
        record_compact_feedback(&mut tracker, &[], 1234);
        assert_eq!(tracker.compact_count, 1);
        assert_eq!(tracker.history.len(), 1);
        assert_eq!(tracker.history[0].tokens_before, 1234);
        assert_eq!(tracker.history[0].tokens_after, 0);
        assert!(!tracker.history[0].user_repeated_topic);
    }
}

#[cfg(test)]
mod context_hygiene_tests {
    use super::*;
    use crate::engine::query_engine::MicroCompactConfig;
    use crate::models::message::{ApiAssistantMessage, ApiUserMessage, ContentBlock};

    fn old_ts() -> String {
        (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339()
    }

    fn assistant_with_tool_use(id: &str, name: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::ToolUse {
                        id: id.to_string(),
                        name: name.to_string(),
                        input: serde_json::json!({}),
                    }],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        }
    }

    fn user_with_result(id: &str, content_len: usize) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::Array(vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": "x".repeat(content_len),
                    })]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    fn result_content(msg: &Message) -> String {
        match &msg.content {
            MessageContent::User { message, .. } => match &message.content {
                Value::Array(arr) => arr[0]
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                _ => panic!("expected array content"),
            },
            _ => panic!("expected user message"),
        }
    }

    fn aggressive() -> MicroCompactConfig {
        MicroCompactConfig {
            min_age_secs: 0,
            min_chars: 10,
        }
    }

    fn pad_to_five(messages: &mut Vec<Message>) {
        while messages.len() < 5 {
            messages.push(Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: old_ts(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: Value::String("filler".to_string()),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            });
        }
    }

    #[test]
    fn micro_compact_names_the_cleared_tool() {
        let mut messages = vec![
            user_with_result("tu_1", 100),
            assistant_with_tool_use("tu_1", "Bash"),
        ];
        pad_to_five(&mut messages);
        micro_compact(&mut messages, aggressive());
        let content = result_content(&messages[0]);
        assert!(
            content.starts_with("[Old tool result cleared — Bash output, "),
            "{}",
            content
        );
        assert!(content.ends_with("chars]"), "{}", content);
    }

    #[test]
    fn micro_compact_unknown_tool_uses_generic_placeholder() {
        let mut messages = vec![user_with_result("tu_missing", 100)];
        pad_to_five(&mut messages);
        micro_compact(&mut messages, aggressive());
        let content = result_content(&messages[0]);
        // The reported size is the JSON-serialized form (string + quotes).
        let serialized_len = serde_json::json!("x".repeat(100)).to_string().len();
        assert_eq!(
            content,
            format!(
                "[Old tool result cleared — originally {} chars]",
                serialized_len
            )
        );
    }

    #[test]
    fn micro_compact_respects_both_thresholds() {
        // Large but young → untouched.
        let mut messages = vec![user_with_result("tu_1", 100)];
        pad_to_five(&mut messages);
        micro_compact(
            &mut messages,
            MicroCompactConfig {
                min_age_secs: 86_400,
                min_chars: 10,
            },
        );
        assert_eq!(result_content(&messages[0]).len(), 100);

        // Old but small → untouched.
        let mut messages = vec![user_with_result("tu_1", 5)];
        pad_to_five(&mut messages);
        micro_compact(&mut messages, aggressive());
        assert_eq!(result_content(&messages[0]).len(), 5);
    }

    #[test]
    fn micro_compact_never_touches_recent_messages() {
        let mut messages = vec![user_with_result("tu_1", 100)];
        pad_to_five(&mut messages);
        micro_compact(&mut messages, MicroCompactConfig::disabled());
        assert_eq!(result_content(&messages[0]).len(), 100);
    }

    #[test]
    fn micro_compact_skips_last_four_messages() {
        let old = user_with_result("tu_1", 100);
        let mut messages = vec![
            assistant_with_tool_use("tu_1", "Bash"),
            old,
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: old_ts(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: Value::Array(vec![serde_json::json!({
                            "type": "tool_result",
                            "tool_use_id": "tu_1",
                            "content": "x".repeat(100),
                        })]),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            },
        ];
        // len == 3 → start == 0 → wait, skip_recent=4 > len → start == 0,
        // everything is "recent" relative to the window cap. Add padding to
        // push the duplicate result outside the last four.
        pad_to_five(&mut messages);
        // Now len == 5, start == 1 → index 0 processed, index 2 (in last 4) not.
        micro_compact(&mut messages, aggressive());
        let content = result_content(&messages[2]);
        assert_eq!(content.len(), 100, "result inside last 4 must stay intact");
    }

    /// #324: Skill tool_results are exempt from micro-compaction — the
    /// payload survives verbatim even when old and oversized.
    #[test]
    fn micro_compact_spares_skill_tool_results() {
        let mut messages = vec![
            user_with_result("tu_skill", 100),
            assistant_with_tool_use("tu_skill", "Skill"),
        ];
        pad_to_five(&mut messages);
        micro_compact(&mut messages, aggressive());
        assert_eq!(
            result_content(&messages[0]).len(),
            100,
            "Skill result must survive micro_compact (#324)"
        );
    }

    /// #324: the exemption is per-tool — in the same old window a Skill
    /// result survives while a Bash result is still placeholdered.
    #[test]
    fn micro_compact_spares_skill_but_placeholders_other_tools() {
        let mut messages = vec![
            user_with_result("tu_s", 100),
            assistant_with_tool_use("tu_s", "Skill"),
            user_with_result("tu_b", 100),
            assistant_with_tool_use("tu_b", "Bash"),
        ];
        // Both results must sit before the last-4 window: pad to 9 so
        // start == 5 covers index 0 (tu_s) and index 2 (tu_b).
        pad_to_five(&mut messages);
        for _ in 0..4 {
            messages.push(Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: old_ts(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: Value::String("filler".to_string()),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            });
        }
        micro_compact(&mut messages, aggressive());
        assert_eq!(
            result_content(&messages[0]).len(),
            100,
            "Skill result untouched"
        );
        assert!(
            result_content(&messages[2]).starts_with("[Old tool result cleared — Bash output, "),
            "non-exempt tools still placeholdered"
        );
    }

    #[test]
    fn strip_orphan_blocks_drops_emptied_user_messages() {
        let mut messages = vec![
            assistant_with_tool_use("tu_1", "Bash"),
            user_with_result("tu_orphan", 50),
        ];
        let (use_ids, result_ids) = collect_tool_ids(&messages);
        let orphans: std::collections::HashSet<String> =
            result_ids.difference(&use_ids).cloned().collect();
        assert_eq!(orphans.len(), 1);
        let removed = strip_orphan_tool_result_blocks(&mut messages, &orphans);
        assert_eq!(removed, 1);
        assert_eq!(messages.len(), 1, "emptied user message must be dropped");
    }

    #[test]
    fn validate_strips_orphan_blocks_but_keeps_valid_and_text() {
        use crate::models::message::ApiUserMessage;
        let mixed_user = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::Array(vec![
                        serde_json::json!({"type": "text", "text": "the tool says:"}),
                        serde_json::json!({"type": "tool_result", "tool_use_id": "tu_1", "content": "valid"}),
                        serde_json::json!({"type": "tool_result", "tool_use_id": "tu_orphan", "content": "orphan"}),
                    ]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        let messages = vec![assistant_with_tool_use("tu_1", "Bash"), mixed_user];
        let fixed = validate_and_fix_tool_messages(&messages);
        assert_eq!(fixed.len(), 2);
        match &fixed[1].content {
            MessageContent::User { message, .. } => match &message.content {
                Value::Array(arr) => {
                    assert_eq!(arr.len(), 2, "orphan block must be stripped");
                    assert_eq!(arr[0]["type"], "text");
                    assert_eq!(arr[1]["tool_use_id"], "tu_1");
                }
                _ => panic!("expected array"),
            },
            _ => panic!("expected user message"),
        }
    }

    #[test]
    fn budget_telemetry_fires_each_level_once_in_order() {
        // Nothing announced: only the first crossed threshold fires even if
        // usage jumps straight past 90%.
        assert_eq!(newly_crossed_budget_level(0, 0), None);
        assert_eq!(newly_crossed_budget_level(49, 0), None);
        assert_eq!(newly_crossed_budget_level(50, 0), Some(50));
        assert_eq!(newly_crossed_budget_level(95, 0), Some(50));

        // After 50% is announced, 75% is next; then 90%; then nothing new.
        assert_eq!(newly_crossed_budget_level(95, 1), Some(75));
        assert_eq!(newly_crossed_budget_level(95, 2), Some(90));
        assert_eq!(newly_crossed_budget_level(95, 3), None);
        // Once every level is announced, even a saturated percentage is quiet
        // (percent math uses saturating_mul, so it cannot overflow).
        assert_eq!(newly_crossed_budget_level(u64::MAX, 3), None);
    }
}

#[cfg(test)]
mod trajectory_summary_tests {
    use super::trajectory_summary;

    /// #381.2 — a tool input carrying a credential is masked *before* the
    /// 300-char cap, so a token straddling the cut cannot leak a prefix.
    #[test]
    fn trajectory_summary_masks_before_truncating() {
        // The `sk-` key starts at ~char 290: truncating first would leave
        // `sk-aaaaaaa` (~10 chars of key material), which no pattern matches.
        let prefix = "p".repeat(289);
        let key = format!("sk-{}", "a".repeat(200));
        let value = serde_json::Value::String(format!("{prefix} {key}"));
        let summary = trajectory_summary(Some(&value));

        assert!(!summary.contains("sk-"), "leaked key material: {summary}");
        assert!(
            summary.contains("[REDACTED"),
            "expected masking marker: {summary}"
        );
    }

    /// The 300-char cap is applied to the masked text, so truncation can no
    /// longer cut a token below the length its pattern requires.
    #[test]
    fn trajectory_summary_caps_at_300_chars() {
        let value = serde_json::Value::String("z".repeat(2_000));
        let summary = trajectory_summary(Some(&value));
        assert_eq!(summary.chars().count(), 300);
        // A credential near the cut is masked away rather than left partial.
        let key = format!("Bearer {}", "b".repeat(40));
        let value = serde_json::Value::String(format!("{} {key}", "y".repeat(280)));
        assert!(!trajectory_summary(Some(&value)).contains("Bearer"));
    }

    #[test]
    fn trajectory_summary_of_missing_input_is_empty() {
        assert_eq!(trajectory_summary(None), "");
    }
}

#[cfg(test)]
mod turn_loop_control_tests {
    use super::*;
    use crate::api::protocol::ApiClientConfig;
    use crate::api::unified::UnifiedClient;
    use crate::engine::query_engine::{AdaptiveCompactTracker, MicroCompactConfig};

    /// Swap HOME to a tempdir for the duration of the test: `run_query_loop`
    /// opens the cross-session DB at `~/.kervan/cross_session.db`, and tests
    /// must stay hermetic (never touch the real home). Goes through the
    /// crate-wide [`crate::brand_home::test_env`] lock so it cannot race another
    /// test's home swap; `KERVAN_HOME` is unset for the same reason.
    struct TempHome {
        _env: crate::brand_home::test_env::HomeEnv,
        _dir: tempfile::TempDir,
    }

    impl TempHome {
        fn new() -> Self {
            let dir = tempfile::TempDir::new().expect("temp home dir");
            let env = crate::brand_home::test_env::HomeEnv::new(Some(dir.path()), None);
            Self {
                _env: env,
                _dir: dir,
            }
        }
    }

    /// Minimal `QueryLoopConfig` for loop-control tests. No network use: the
    /// closed-channel test exits before the first API call is built.
    fn make_loop_config() -> QueryLoopConfig {
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        QueryLoopConfig {
            expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
                api_key: "test".to_string(),
                base_url: None,
                max_retries: None,
                api_path: None,
            })),
            tools: vec![],
            model: "test-model".to_string(),
            max_turns: Some(8),
            cwd: std::path::PathBuf::from("/tmp"),
            custom_system_prompt: None,
            append_system_prompt: None,
            project_instructions: None,
            git_info: None,
            thinking_config: crate::engine::query_engine::ThinkingConfig::Disabled,
            abort_rx,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 2,
            token_counter: Arc::new(tokio::sync::Mutex::new(
                crate::engine::token_counter::TokenCounter::new(200_000, 0.7),
            )),
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            compact_fail_count: 0,
            recent_messages_for_rules: vec![],
            file_cache: None,
            tool_result_store: None,
            initial_budget: None,
            cached_rules_raw: vec![],
            adaptive_compact: AdaptiveCompactTracker::new(),
            tool_health: Arc::new(crate::engine::tool_health::ToolHealthTracker::new()),
            permission: None,
            telemetry: None,
            evolution: None,
            max_budget_usd: None,
            max_tokens_budget: None,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            sessions_dir: None,
            api_timeout_secs: 300,
        }
    }

    fn user_text_message(text: &str) -> Message {
        Message {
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
        }
    }

    /// Minimal local server that drains each request before answering with a
    /// fixed 400 body. Returns its base URL and a request counter.
    fn spawn_400_server(
        body: &'static str,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                seen.fetch_add(1, Ordering::SeqCst);
                // Drain the request so reqwest never sees a reset mid-send.
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        (format!("http://{addr}"), count)
    }

    /// Regression (issue #414 defect 2): the 100% grace injection is
    /// flag-guarded like the 70%/90% warnings. `turn_count` only advances
    /// after a tool turn, so a 429/5xx retry re-enters the loop at the same
    /// `turn_count == max` and an unguarded injection would append a
    /// duplicate `user` message on every retry.
    #[test]
    fn budget_exhaustion_injection_fires_once_per_query() {
        let mut messages: Vec<Message> = Vec::new();
        let mut state = TurnRetryState::new(None);

        // Below the limit: nothing.
        assert!(!state.should_inject_exhaustion(7, 10));
        assert!(messages.is_empty(), "no injection below the limit");

        // At the limit: exactly one injection.
        assert!(state.should_inject_exhaustion(10, 10));
        inject_iteration_budget_exhaustion(&mut messages, 10, 10);
        assert_eq!(messages.len(), 1);
        assert!(matches!(&messages[0].content, MessageContent::User { .. }));

        // A retry re-enters at the same turn_count: no duplicate copy.
        assert!(!state.should_inject_exhaustion(10, 10));
        assert_eq!(messages.len(), 1, "injection must be flag-guarded");

        // Past the limit the hard stop handles it; the helper stays quiet.
        assert!(!state.should_inject_exhaustion(11, 10));
        assert_eq!(messages.len(), 1);
    }

    #[test]
    fn promise_nudge_injects_once_per_query() {
        let mut messages: Vec<Message> = Vec::new();
        let mut state = TurnRetryState::new(None);

        // (has_tools, is_first_turn, after_tool_error, user_is_question, text_chars)
        // A mid-task text-only final answer never nudges.
        assert!(!state.should_nudge_for_promise(true, false, false, false, 40));
        assert!(messages.is_empty());

        // A first-turn short reply to a task nudges exactly once.
        assert!(state.should_nudge_for_promise(true, true, false, false, 40));
        inject_promise_without_tool_nudge(&mut messages);
        assert_eq!(messages.len(), 1);
        assert!(matches!(&messages[0].content, MessageContent::User { .. }));

        // The guard is spent: a second text-only turn completes normally.
        assert!(!state.should_nudge_for_promise(true, true, false, false, 40));
        assert_eq!(messages.len(), 1, "nudge must be one-shot");
    }

    #[test]
    fn last_user_message_question_detection_skips_tool_results() {
        let user =
            |content: &str, tool_use_result: Option<crate::models::message::ToolUseResult>| {
                Message {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    content: MessageContent::User {
                        message: ApiUserMessage {
                            role: "user".to_string(),
                            content: Value::String(content.to_string()),
                        },
                        is_meta: false,
                        tool_use_result,
                    },
                }
            };
        let question = user("What is the capital?", None);
        let task = user("Fix the parser.", None);
        assert!(last_user_message_is_question(std::slice::from_ref(
            &question
        )));
        assert!(!last_user_message_is_question(std::slice::from_ref(&task)));
        // A tool-result turn after the question does not hide it.
        let tool_turn = user(
            "ok",
            Some(crate::models::message::ToolUseResult {
                tool_use_id: "t1".to_string(),
                output: serde_json::json!({"stdout": "done"}),
                is_error: false,
            }),
        );
        assert!(last_user_message_is_question(&[question, tool_turn]));
        assert!(!last_user_message_is_question(&[]));
    }

    /// Regression (issue #414 defect 3): the loop must notice that the event
    /// consumer dropped the receiver and stop cleanly, instead of issuing
    /// billed model calls nobody will ever see. The API endpoint is a local
    /// socket that accepts but never answers, so without the loop-top
    /// liveness check the first API call would hang and this test would time
    /// out.
    #[tokio::test]
    async fn query_loop_stops_when_event_channel_is_closed() {
        let _home = TempHome::new();

        // A never-answering endpoint: any API attempt hangs past the test
        // timeout, making the regression observable.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        std::thread::spawn(move || {
            // Accept one connection and hold it open without responding.
            let _ = listener.accept();
            std::thread::sleep(std::time::Duration::from_secs(60));
        });

        let (tx, rx) = mpsc::channel(64);
        drop(rx); // consumer gone before the first turn

        let mut messages = vec![user_text_message("hello")];
        let mut config = make_loop_config();
        config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: Some(format!("http://{addr}")),
            max_retries: None,
            api_path: None,
        }));

        // The liveness check sits at the very top of the first iteration, so
        // the loop must return long before any API call could be attempted.
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            run_query_loop(&mut messages, config, tx),
        )
        .await
        .expect("loop must not hang when the event channel is closed");
    }

    /// The retry budget is bounded by both a hard cap and `max_turns`, so a
    /// retry storm cannot outlive the configured turn limit (issue #438).
    #[test]
    fn retry_budget_never_exceeds_max_turns() {
        assert_eq!(retry_budget_for(Some(3)), 3);
        assert_eq!(retry_budget_for(Some(100)), MAX_API_RETRY_ATTEMPTS);
        assert_eq!(retry_budget_for(None), MAX_API_RETRY_ATTEMPTS);
    }

    /// A provider that returns the same classified 400 forever must make a
    /// bounded number of calls and terminate with a distinct error, even when
    /// the compact circuit breaker keeps returning `Retry` (issue #438).
    #[tokio::test]
    async fn repeated_context_overflow_400_terminates_within_retry_budget() {
        let _home = TempHome::new();

        let (base_url, requests) = spawn_400_server(
            r#"{"type":"error","error":{"type":"bad_request","message":"maximum context length exceeded"}}"#,
        );

        let (tx, mut rx) = mpsc::channel(256);
        let mut messages = vec![user_text_message("hello")];
        let mut config = make_loop_config();
        config.max_turns = Some(20);
        // Force the circuit-breaker branch so every 400 maps to `Retry`.
        config.compact_fail_count = crate::engine::failover::MAX_COMPACT_FAILURES;
        config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: Some(base_url),
            max_retries: None,
            api_path: None,
        }));

        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            run_query_loop(&mut messages, config, tx),
        )
        .await
        .expect("retry storm must terminate");

        let mut errors = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let EngineEvent::Error(err) = event {
                errors.push((err.code, err.message));
            }
        }
        assert!(
            errors
                .iter()
                .any(|(code, _)| code == "retry_limit_exceeded"),
            "expected retry_limit_exceeded, got {errors:?}"
        );
        let calls = requests.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            calls <= 20,
            "must not exceed the configured turn limit, got {calls}"
        );
    }

    /// A short history with an oversized message makes `compact_messages` a
    /// no-op. That must not reset the breaker into another retry: the loop
    /// terminates instead of spinning (issue #438).
    #[tokio::test]
    async fn no_progress_compact_does_not_retry_forever() {
        let _home = TempHome::new();

        let (base_url, requests) = spawn_400_server(
            r#"{"type":"error","error":{"type":"bad_request","message":"maximum context length exceeded"}}"#,
        );

        let (tx, mut rx) = mpsc::channel(256);
        let mut messages = vec![user_text_message("hello")];
        let mut config = make_loop_config();
        config.compact_fail_count = 0;
        config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: Some(base_url),
            max_retries: None,
            api_path: None,
        }));

        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            run_query_loop(&mut messages, config, tx),
        )
        .await
        .expect("no-progress compact must not spin");

        let mut saw_error = false;
        while let Ok(event) = rx.try_recv() {
            if matches!(event, EngineEvent::Error(_)) {
                saw_error = true;
            }
        }
        assert!(saw_error, "expected a terminal error event");
        let calls = requests.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            calls <= 3,
            "no-progress compact should stop promptly, got {calls}"
        );
    }
}
