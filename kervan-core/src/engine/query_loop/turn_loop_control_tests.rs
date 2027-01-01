use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{AdaptiveCompactTracker, MicroCompactConfig};

/// Question shape over the production text extractor (the prod
/// helper was removed with its last caller in #1056).
fn last_user_message_is_question(messages: &[Message]) -> bool {
    last_user_message_text(messages).is_some_and(|s| s.contains(QUESTION_CHARS))
}

/// Swap HOME to a tempdir for the duration of the test: `run_query_loop`
/// opens the cross-session DB at `~/.kervan/cross_session.db`, and tests
/// must stay hermetic (never touch the real home). Goes through the
/// crate-wide [`crate::brand_home::test_env`] lock so it cannot race another
/// test's home swap; `KERVAN_HOME` is unset for the same reason.
pub(super) struct TempHome {
    _env: crate::brand_home::test_env::HomeEnv,
    _dir: tempfile::TempDir,
}

impl TempHome {
    pub(super) fn new() -> Self {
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
pub(super) fn make_loop_config() -> QueryLoopConfig {
    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    QueryLoopConfig {
        expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: None,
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
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        caller_node_urn: None,
    }
}

pub(super) fn user_text_message(text: &str) -> Message {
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

    // (has_tools, is_first_turn, user_is_question, text_chars)
    // A mid-task text-only final answer never nudges.
    assert!(state
        .decide_promise_nudge(true, false, false, false, 40, PendingWork::NotApplicable)
        .is_none());
    assert!(messages.is_empty());

    // A first-turn short reply to a task nudges exactly once.
    assert!(state
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_some());
    inject_promise_without_tool_nudge(&mut messages, PromiseNudgeTrigger::FirstTurn);
    assert_eq!(messages.len(), 1);
    assert!(matches!(&messages[0].content, MessageContent::User { .. }));

    // The guard is spent: a second text-only turn completes normally.
    assert!(state
        .decide_promise_nudge(true, true, false, false, 40, PendingWork::NotApplicable)
        .is_none());
    assert_eq!(messages.len(), 1, "nudge must be one-shot");
}

#[test]
fn last_user_message_question_detection_skips_tool_results() {
    let user =
        |content: &str, tool_use_result: Option<crate::models::message::ToolUseResult>| Message {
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

#[test]
fn last_user_message_question_detection_handles_array_and_meta_shapes() {
    let array_user = |blocks: Value, is_meta: bool| Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: blocks,
            },
            is_meta,
            tool_use_result: None,
        },
    };
    // Array-shaped genuine prompts (gateway/attachment turns) count.
    let array_question = array_user(
        serde_json::json!([{"type": "text", "text": "Why did it fail?"}]),
        false,
    );
    assert!(last_user_message_is_question(std::slice::from_ref(
        &array_question
    )));
    let array_task = array_user(
        serde_json::json!([{"type": "text", "text": "Fix the parser."}]),
        false,
    );
    assert!(!last_user_message_is_question(std::slice::from_ref(
        &array_task
    )));
    // An array carrying a tool_result is a continuation, not a prompt:
    // the question beneath it still decides.
    let mixed = array_user(
        serde_json::json!([
            {"type": "text", "text": "stray"},
            {"type": "tool_result", "tool_use_id": "t1", "content": "ok"},
        ]),
        false,
    );
    assert!(last_user_message_is_question(&[
        array_question.clone(),
        mixed
    ]));
    // A meta reminder on top does not hide the genuine prompt beneath.
    let reminder = array_user(
        serde_json::json!([{"type": "text", "text": "System reminder"}]),
        true,
    );
    assert!(last_user_message_is_question(&[array_question, reminder]));
}

#[test]
fn trivial_opener_shapes_are_structural_only() {
    // Ultra-short prompts are openers regardless of the reply (#1056).
    assert!(is_trivial_opener(Some("hi"), Some("Hello!")));
    assert!(is_trivial_opener(
        Some("你好"),
        Some("你好！有什么可以帮你？")
    ));
    assert!(is_trivial_opener(Some("  hey  "), None));
    // Short prompt answered with a question back is an opener exchange.
    assert!(is_trivial_opener(
        Some("hello there"),
        Some("Hello! How can I help you today?")
    ));
    // Trailing emoji/closers/quotes and ?! sequences after the
    // question mark still count as a question back (#1074).
    assert!(is_trivial_opener(
        Some("hello there"),
        Some("How can I help? 😊")
    ));
    assert!(is_trivial_opener(
        Some("hello there"),
        Some("How can I help you today?!")
    ));
    assert!(is_trivial_opener(
        Some("hello there"),
        Some("How can I help you today?”")
    ));
    // Markdown syntax after the `?` is formatting, not a closer/emoji
    // trailer — a promise-to-act must still earn its nudge (#1080 review).
    assert!(!is_trivial_opener(
        Some("hello there"),
        Some("I'll do `it?`")
    ));
    assert!(!is_trivial_opener(
        Some("hello there"),
        Some("I'll do it **now?**")
    ));
    // A bare exclamation is not a question back.
    assert!(!is_trivial_opener(
        Some("hello there"),
        Some("Ready when you are!")
    ));
    // Terse tasks stay actionable: over the ultra-short bound, or not
    // answered with a question.
    assert!(!is_trivial_opener(
        Some("run tests"),
        Some("I'll run the tests now.")
    ));
    assert!(!is_trivial_opener(
        Some("fix the parser"),
        Some("I'll investigate the parser next.")
    ));
    // No genuine user prompt: never trivial (other triggers decide).
    assert!(!is_trivial_opener(None, Some("Hello!")));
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

// ── Promise-guard integration harness (#1058/#1059 acceptance) ─────────────
//
// A scripted Anthropic SSE server: each API call pops the next queued
// response body. Frames must be `data: {...}\n\n` events ending with
// `message_stop`. The fake tool grants itself permission so no
// interactive prompt is needed headlessly.

use crate::engine::telemetry::collector::TelemetryCollector;
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolPermissionCheckResult, ToolResult,
};

/// One scripted API response: an Anthropic SSE event stream.
pub(super) struct ScriptedTurns {
    pub(super) bodies: std::sync::Mutex<std::collections::VecDeque<String>>,
    pub(super) requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

pub(super) fn spawn_sse_server(bodies: Vec<String>) -> (String, std::sync::Arc<ScriptedTurns>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let script = Arc::new(ScriptedTurns {
        bodies: std::sync::Mutex::new(bodies.into_iter().collect()),
        requests: Arc::new(AtomicUsize::new(0)),
    });
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let worker = Arc::clone(&script);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            worker.requests.fetch_add(1, Ordering::SeqCst);
            // Drain the request (headers + body) so reqwest never sees a
            // reset mid-send; the scripted reply is independent of it.
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let body = worker
                .bodies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| sse_text_turn("script exhausted"));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), script)
}

pub(super) fn sse_frame(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

/// Anthropic SSE stream for a single text block + accurate usage seed.
pub(super) fn sse_text_turn(text: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
    ));
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{escaped}}}}}"#
    )));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

/// Anthropic SSE stream for one tool_use block (`Probe` by default).
pub(super) fn sse_tool_turn(tool: &str, tool_id: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","name":"{tool}","id":"{tool_id}"}}}}"#
    )));
    // Explicit `{}`: an empty buffer is a dropped call at ingest (#1183).
    out.push_str(&sse_frame(
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

/// Read-only fake tool: grants itself, succeeds (or fails when
/// `fail_on_call` is set) — enough to drive the loop's tool path headlessly.
pub(super) struct ProbeTool {
    fail_on_call: Option<u32>,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl ProbeTool {
    pub(super) fn ok() -> Arc<dyn Tool> {
        Arc::new(Self {
            fail_on_call: None,
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        })
    }
    fn fail_nth(
        n: u32,
    ) -> (
        Arc<dyn Tool>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (
            Arc::new(Self {
                fail_on_call: Some(n),
                calls: Arc::clone(&calls),
            }),
            calls,
        )
    }
}

#[async_trait::async_trait]
impl Tool for ProbeTool {
    fn name(&self) -> &str {
        "Probe"
    }
    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".into(),
            properties: None,
            required: None,
            description: None,
        }
    }
    fn prompt(&self) -> String {
        "Probe tool for promise-guard integration tests".into()
    }
    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }
    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }
    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if self.fail_on_call == Some(n as u32) {
            return Err(ToolError::ExecutionFailed("probe failure".into()));
        }
        Ok(ToolResult {
            data: serde_json::json!({ "ok": true }),
            is_error: false,
        })
    }
    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
}

/// Loop config wired to the scripted server, a fake tool, an in-tempdir
/// telemetry collector and a temp cwd (todo store lives there).
pub(super) fn promise_guard_config(
    base_url: String,
    tool: Arc<dyn Tool>,
    cwd: std::path::PathBuf,
    telemetry: Arc<TelemetryCollector>,
) -> QueryLoopConfig {
    let mut config = make_loop_config();
    config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(base_url),
        api_path: None,
    }));
    config.tools = vec![tool];
    config.cwd = cwd;
    config.telemetry = Some(telemetry);
    config.session_id = Some("promise-guard-test".to_string());
    config
}

pub(super) fn write_todo(cwd: &std::path::Path, items: &[(&str, bool)]) {
    let dir = cwd.join(".kervan");
    std::fs::create_dir_all(&dir).unwrap();
    // Schema mirrors `TodoItem` in todo_write_tool.rs (text/completed/
    // priority/created_at) so the pending-work count parses it for real.
    let rows: Vec<serde_json::Value> = items
        .iter()
        .map(|(text, completed)| {
            serde_json::json!({
                "text": text,
                "completed": completed,
                "priority": "medium",
                "created_at": "2026-12-09T00:00:00Z",
            })
        })
        .collect();
    std::fs::write(dir.join("todo.json"), serde_json::to_string(&rows).unwrap()).unwrap();
    // Freshness (#1061): the guard only counts a store written during
    // this query. Stamp the mtime just ahead of the loop's start
    // instant to simulate the model writing todos mid-query.
    set_todo_mtime(
        cwd,
        std::time::SystemTime::now() + std::time::Duration::from_secs(2),
    );
}

/// Set the todo store's mtime (#1061 stale-store simulation).
pub(super) fn set_todo_mtime(cwd: &std::path::Path, when: std::time::SystemTime) {
    let path = cwd.join(".kervan").join("todo.json");
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    let times = std::fs::FileTimes::new().set_modified(when);
    file.set_times(times).unwrap();
}

/// #1059 acceptance 1+6 / #1058 acceptance 1+3: a three-turn task — tool
/// turn, then a short text-only promise with pending todo work, then (after
/// exactly one nudge) a tool call, then a final answer — nudges exactly
/// once with `mid_task_pending`, and the retry turn's row carries
/// `retry_had_tool_call = true`.
#[tokio::test]
async fn mid_task_promise_with_pending_work_nudges_once_and_records() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    // Turn 1: tool call. Turn 2: short promise (pending work exists).
    // Turn 3: tool call again. Turn 4: final answer (todo completed by the
    // script between turns — see write below is pre-seeded open, so the
    // final answer at turn 4 would still see pending work; the guard is
    // already spent, which is exactly the one-shot bound under test).
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("I'll look into the parser next."),
        sse_tool_turn("Probe", "tu2"),
        sse_text_turn("Done — the parser is fixed."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", false)]);

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("scripted three-turn task must terminate");

    // Exactly one nudge injection in history.
    let nudges = messages
        .iter()
        .filter(|m| match &m.content {
            MessageContent::User { message, .. } => message
                .content
                .as_str()
                .is_some_and(|s| s.contains("contained no tool call")),
            _ => false,
        })
        .count();
    assert_eq!(nudges, 1, "exactly one mid-task nudge injected");

    // Telemetry: one mid_task_pending firing with retry tool call = true.
    let stats = collector.get_stats().unwrap();
    assert_eq!(
        stats.promise_nudges_by_trigger.get("mid_task_pending"),
        Some(&1),
        "mid_task_pending firing recorded once, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(
        stats.promise_nudge_retry_tool_calls, 1,
        "retry turn had a tool call"
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        4,
        "four scripted API calls"
    );
    let _ = &mut rx;
}

/// #1059 acceptance 2: a mid-task final summary with pending work EMPTY
/// never nudges; the query completes after exactly two calls.
#[tokio::test]
async fn mid_task_final_answer_with_empty_todo_never_nudges() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("All done."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", true)]);

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("completed task must terminate");

    assert!(
        messages.iter().all(|m| match &m.content {
            MessageContent::User { message, .. } => !message
                .content
                .as_str()
                .is_some_and(|s| s.contains("contained no tool call")),
            _ => true,
        }),
        "no nudge injected when pending work is empty"
    );
    let stats = collector.get_stats().unwrap();
    assert!(
        stats.promise_nudges_by_trigger.is_empty(),
        "no firing recorded, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(stats.promise_nudge_retry_tool_calls, 0);
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "tool turn + final answer only"
    );
}

/// #1059 acceptance 3: no todo file at all → today's behaviour exactly
/// (no nudge, no error), even mid-task with a short promise.
#[tokio::test]
async fn mid_task_without_todo_source_behaves_as_before() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("I'll check the parser next."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    // No todo.json written: Unavailable on this surface.

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("no pending source must not error or hang");

    let stats = collector.get_stats().unwrap();
    assert!(
        stats.promise_nudges_by_trigger.is_empty(),
        "no firing without a pending source, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "tool turn + text finish, no retry call"
    );
}

/// #1061: open todos from an earlier query (store mtime before this
/// query started) are not this query's pending work — a short mid-task
/// reply completes without a nudge even though items remain open.
#[tokio::test]
async fn mid_task_with_stale_todo_store_never_nudges() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("I'll check the parser next."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", false)]);
    // Age the store to before this query started: leftovers, not work.
    set_todo_mtime(
        cwd.path(),
        std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
    );

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("stale todo store must not hang the query");

    let stats = collector.get_stats().unwrap();
    assert!(
        stats.promise_nudges_by_trigger.is_empty(),
        "no firing from a stale todo store, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "tool turn + text finish, no retry call"
    );
}

/// #1056: a greeting exchange completes in one turn — the first-turn
/// trigger stays silent for a trivial opener answered with a question.
#[tokio::test]
async fn greeting_first_turn_never_nudges() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) =
        spawn_sse_server(vec![sse_text_turn("Hello! How can I help you today?")]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("hi")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("greeting must terminate");

    let stats = collector.get_stats().unwrap();
    assert!(
        stats.promise_nudges_by_trigger.is_empty(),
        "no firing on a greeting opener, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one API call, no nudge retry"
    );
}

/// #1059 acceptance 4 + #1058 acceptance 2: error-trigger nudge spent the
/// one-shot, so a later mid-task promise in the same query does NOT inject
/// a second nudge; the only recorded firing is `error` with
/// `retry_had_tool_call = false` (the retry turn went text-only again).
#[tokio::test]
async fn error_trigger_spends_one_shot_across_triggers() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"), // turn 1: tool (will fail)
        sse_text_turn("The probe failed; retrying shortly."), // turn 2: text after error → error nudge
        sse_text_turn("I'll investigate the parser now…"), // turn 3: text-only retry → completes, no second nudge
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", false)]);
    let (tool, _calls) = ProbeTool::fail_nth(1);

    let config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("one-shot across triggers must terminate");

    let nudges = messages
        .iter()
        .filter(|m| match &m.content {
            MessageContent::User { message, .. } => message
                .content
                .as_str()
                .is_some_and(|s| s.contains("contained no tool call")),
            _ => false,
        })
        .count();
    assert_eq!(nudges, 1, "exactly one injection across both triggers");

    let stats = collector.get_stats().unwrap();
    assert_eq!(
        stats.promise_nudges_by_trigger.get("error"),
        Some(&1),
        "error firing recorded, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert!(
        !stats
            .promise_nudges_by_trigger
            .contains_key("mid_task_pending"),
        "mid-task must not fire after the one-shot is spent"
    );
    assert_eq!(
        stats.promise_nudge_retry_tool_calls, 0,
        "retry turn had no tool call"
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "tool + error-nudge retry + text finish"
    );
}

/// #1058 acceptance 1+5 (shape updated by #1056): a short first-turn
/// stall reply to a task prompt is encoded with
/// `user_is_question = false`; the retry turn's row carries
/// `first_turn` and — when the retry goes text-only — `false`. The
/// greeting shape this test originally pinned no longer fires at all
/// (#1056 trivial-opener suppression; see
/// `greeting_first_turn_never_nudges`).
#[tokio::test]
async fn first_turn_stall_records_user_is_question_false() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_text_turn("I'll look into the parser next."),
        sse_text_turn("Ready when you are."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("first-turn stall retry must terminate");

    let stats = collector.get_stats().unwrap();
    assert_eq!(
        stats.promise_nudges_by_trigger.get("first_turn"),
        Some(&1),
        "first_turn firing recorded, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(stats.promise_nudge_retry_tool_calls, 0);
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "stall + nudged retry"
    );

    // The greeting-shape encoding (#1058 acceptance 5): the telemetry event
    // row must show user_is_question = Some(false).
    let page = collector.query_events(Some(50), None, None).unwrap();
    let firing = page
        .events
        .iter()
        .find(|e| e.nudge_trigger.as_deref() == Some("first_turn"))
        .expect("a first_turn telemetry event row exists");
    assert_eq!(
        firing.nudge_user_is_question,
        Some(false),
        "greeting encoded with user_is_question = false"
    );
    assert_eq!(firing.retry_had_tool_call, Some(false));
}

/// Server that sends a 200 SSE header + `prefix` then holds the connection
/// open for `hold`, signalling once the prefix is flushed. Used by the
/// #1167 timeout/abort/TTFT tests to stall mid-stream.
pub(super) fn spawn_stall_sse_server(
    prefix: String,
    hold: std::time::Duration,
) -> (String, std::sync::Arc<tokio::sync::Notify>) {
    use std::io::{Read, Write};
    use std::sync::Arc;
    let notify = Arc::new(tokio::sync::Notify::new());
    let worker = Arc::clone(&notify);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            // No Content-Length: the body stays open until the hold elapses,
            // so reqwest's SSE parser sees a live, stalled stream.
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers.as_bytes());
            let _ = stream.write_all(prefix.as_bytes());
            let _ = stream.flush();
            worker.notify_one();
            std::thread::sleep(hold);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), notify)
}

fn partial_text_prefix(text: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
    ));
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{escaped}}}}}"#
    )));
    out
}

/// (#1167) Timeout before any token: terminal row carries `stream_timeout`,
/// attempts = 1, and a NULL TTFT; the unanswered prompt is popped.
#[tokio::test]
async fn stream_timeout_before_token_records_reason_and_metrics() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, ready) =
        spawn_stall_sse_server(String::new(), std::time::Duration::from_secs(5));
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.api_timeout_secs = 2;
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(run_query_loop(&mut messages, config, tx), ready.notified())
    })
    .await
    .expect("timeout must terminate the query");

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 1);
    assert_eq!(stats.failed_turns, 1);
    assert_eq!(stats.aborted_turns, 0);
    assert_eq!(stats.ttft_sample_count, 0);
    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("failed"));
    assert_eq!(row.error_code.as_deref(), Some("stream_timeout"));
    assert_eq!(row.first_token_ms, None);
    assert_eq!(row.attempts, Some(1));
    assert!(messages.is_empty(), "unanswered user prompt is popped");
}

/// (#1167) Timeout after a token arrived: the row keeps `stream_timeout` and
/// records the TTFT observed before the ceiling fired.
#[tokio::test]
async fn stream_timeout_after_token_records_ttft_and_reason() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, ready) = spawn_stall_sse_server(
        partial_text_prefix("partial answer"),
        std::time::Duration::from_secs(5),
    );
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.api_timeout_secs = 2;
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(run_query_loop(&mut messages, config, tx), ready.notified())
    })
    .await
    .expect("timeout must terminate the query");

    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("failed"));
    assert_eq!(row.error_code.as_deref(), Some("stream_timeout"));
    assert!(row.first_token_ms.is_some(), "token arrived before timeout");
    assert_eq!(row.attempts, Some(1));
}

/// (#1167) Mid-stream abort after a token: the terminal row carries the
/// `aborted` reason plus the TTFT observed before the abort.
#[tokio::test]
async fn stream_abort_after_token_records_reason_and_ttft() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, _notify) = spawn_stall_sse_server(
        partial_text_prefix("partial answer"),
        std::time::Duration::from_secs(2),
    );
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    config.abort_rx = abort_rx;
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let loop_fut = run_query_loop(&mut messages, config, tx);
        tokio::pin!(loop_fut);
        tokio::select! {
            _ = async {
                // Wait for the first streamed chunk so the parser has
                // definitely observed the token before we abort.
                while let Some(event) = rx.recv().await {
                    if matches!(event, EngineEvent::AssistantChunk { .. }) {
                        break;
                    }
                }
            } => {
                abort_tx.send(true).unwrap();
                loop_fut.await;
            }
            _ = &mut loop_fut => {}
        }
    })
    .await
    .expect("aborted query must terminate");

    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("aborted"));
    assert_eq!(row.error_code.as_deref(), Some("aborted"));
    assert!(row.first_token_ms.is_some(), "token arrived before abort");
    assert_eq!(row.attempts, Some(1));
}

/// (#1167) A truncated empty stream retried across loop iterations records
/// attempts = 2 on the completed row; TTFT spans from the first attempt.
#[tokio::test]
async fn truncated_retry_records_attempts_and_ttft() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let truncated = sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    );
    let (base_url, script) = spawn_sse_server(vec![truncated, sse_text_turn("recovered")]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.tools.clear(); // promise guard is a no-op without tools
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("retried query must terminate");

    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "truncated stream must be retried once"
    );
    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("completed"));
    assert_eq!(row.attempts, Some(2));
    assert!(
        row.first_token_ms.is_some(),
        "second attempt produced a token"
    );
}

/// Server script (#1198): request 1 → first SSE body, request 2 → HTTP
/// 429, later requests → second SSE body.
fn spawn_sse_429_sse_server(
    first: String,
    last: String,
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
            let n = seen.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let resp = match n {
                0 => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    first.len(),
                    first
                ),
                1 => {
                    let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
                    format!(
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                }
                _ => format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    last.len(),
                    last
                ),
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), count)
}

/// Server that answers the first request with HTTP 429 and later requests
/// with the supplied SSE body.
fn spawn_429_then_sse_server(
    sse_body: String,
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
            let n = seen.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let resp = if n == 0 {
                let body =
                    r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
                format!(
                    "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                )
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), count)
}

/// First connection returns a closed truncated SSE body; later connections
/// send SSE headers, notify, then hold the body open.
fn spawn_truncated_then_stall_server(
    first_body: String,
    hold: std::time::Duration,
) -> (
    String,
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let ready = Arc::new(tokio::sync::Notify::new());
    let worker = Arc::clone(&ready);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let n = seen.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            if n == 0 {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    first_body.len(),
                    first_body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Both);
            } else {
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(headers.as_bytes());
                let _ = stream.flush();
                worker.notify_one();
                std::thread::sleep(hold);
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        }
    });
    (format!("http://{addr}"), ready, count)
}

/// (#1167) A rate-limit fallback retries the loop with the next model; the
/// completed row records attempts = 2.
#[tokio::test]
async fn rate_limit_fallback_records_attempts() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, requests) = spawn_429_then_sse_server(sse_text_turn("recovered"));
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.tools.clear();
    config.max_retries_per_model = 1;
    config.fallback_models = vec!["fallback-model".to_string()];
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("fallback query must terminate");

    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("completed"));
    assert_eq!(row.attempts, Some(2));
    assert_eq!(row.model.as_deref(), Some("fallback-model"));
}

/// (#1167) A truncated-stream retry followed by a terminal provider error
/// records both attempts on the failed row.
#[tokio::test]
async fn retry_then_terminal_error_records_attempts() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let truncated = sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    );
    let provider_error =
        sse_frame(r#"{"type":"error","error":{"type":"api_error","message":"upstream failed"}}"#);
    let (base_url, script) = spawn_sse_server(vec![truncated, provider_error]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.tools.clear();
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("terminal error query must terminate");

    assert_eq!(script.requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("failed"));
    assert_eq!(row.error_code.as_deref(), Some("stream_error"));
    assert_eq!(row.attempts, Some(2));
    assert_eq!(row.first_token_ms, None);
}

/// (#1167) A truncated-stream retry followed by a timed-out second attempt
/// records attempts = 2 on the terminal timeout row.
#[tokio::test]
async fn retry_then_timeout_records_attempts() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let truncated = sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    );
    let (base_url, ready, requests) =
        spawn_truncated_then_stall_server(truncated, std::time::Duration::from_secs(5));
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.tools.clear();
    config.api_timeout_secs = 2;
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("say hello")];
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(run_query_loop(&mut messages, config, tx), ready.notified())
    })
    .await
    .expect("retried timeout query must terminate");

    assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    let page = collector.query_events(Some(20), None, None).unwrap();
    let row = page.events.iter().find(|e| e.kind == "turn").unwrap();
    assert_eq!(row.outcome.as_deref(), Some("failed"));
    assert_eq!(row.error_code.as_deref(), Some("stream_timeout"));
    assert_eq!(row.attempts, Some(2));
    assert!(messages.is_empty(), "unanswered user prompt is popped");
}

/// (#1198) Grace is enforced, not advisory: tool calls in the grace
/// response (turn_count == max_turns) must not execute; the query ends
/// Complete instead of running the tool and then hitting MaxTurns.
#[tokio::test]
async fn grace_response_tool_calls_are_not_executed() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_tool_turn("Probe", "tu2"),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let (tool, calls) = ProbeTool::fail_nth(999);
    let mut config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.max_turns = Some(1);
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("do the thing")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("grace query must terminate");

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "grace-response tool call must not execute"
    );
    assert_eq!(script.requests.load(std::sync::atomic::Ordering::SeqCst), 2);
    let mut statuses = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Result(result) = event {
            statuses.push(result.status);
        }
    }
    assert_eq!(statuses, vec![QueryStatus::Complete]);
}

/// (#1198) A 429 on the grace call retries the grace call instead of
/// consuming it: the grace text is still delivered and completes.
#[tokio::test]
async fn grace_call_survives_429_retry() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, requests) = spawn_sse_429_sse_server(
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("final handoff"),
    );
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let (tool, calls) = ProbeTool::fail_nth(999);
    let mut config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    config.max_turns = Some(1);
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("do the thing")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("grace query must terminate after the 429 retry");

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the pre-grace tool turn executes"
    );
    assert_eq!(
        requests.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "tool turn + 429 + retried grace call"
    );
    let mut results = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Result(result) = event {
            results.push(result);
        }
    }
    assert_eq!(results.len(), 1, "exactly one terminal result");
    assert_eq!(results[0].status, QueryStatus::Complete);
    assert_eq!(results[0].text.as_deref(), Some("final handoff"));
}

/// `(locality, caller_node_urn)` pairs a capturing tool observed.
type LocalityObservations = Vec<(crate::tools::trait_def::ExecutionLocality, Option<String>)>;

/// Records the `ToolContext` locality/caller it observes per call.
struct LocalityCapturingTool {
    seen: std::sync::Arc<std::sync::Mutex<LocalityObservations>>,
}

#[async_trait::async_trait]
impl Tool for LocalityCapturingTool {
    fn name(&self) -> &str {
        "Probe"
    }
    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".into(),
            properties: None,
            required: None,
            description: None,
        }
    }
    fn prompt(&self) -> String {
        "Locality capturing probe".into()
    }
    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }
    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }
    async fn call(
        &self,
        _input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        self.seen
            .lock()
            .unwrap()
            .push((context.locality.clone(), context.caller_node_urn.clone()));
        Ok(ToolResult {
            data: serde_json::json!({ "ok": true }),
            is_error: false,
        })
    }
    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
}

/// Cut-wire for `query_loop.rs` ToolContext construction: the locality and
/// caller URN stamped on `QueryLoopConfig` must reach the tool's
/// `ToolContext` on a real tool turn — not just survive in the config
/// struct (loop_config_tests stops at the config).
#[tokio::test]
async fn tool_context_carries_config_locality_and_caller_node_urn() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let (base_url, script) =
        spawn_sse_server(vec![sse_tool_turn("Probe", "tu1"), sse_text_turn("Done.")]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let tool: Arc<dyn Tool> = Arc::new(LocalityCapturingTool {
        seen: std::sync::Arc::clone(&seen),
    });

    let mut config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let remote = crate::tools::trait_def::ExecutionLocality::Remote {
        node_urn: "urn:kervan:node:worker-42".to_string(),
        node_alias: "worker-42".to_string(),
        owner_pubkey_hex: "cafe01".to_string(),
    };
    config.locality = remote.clone();
    config.caller_node_urn = Some("urn:kervan:node:caller-9".to_string());

    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("do the thing")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("locality probe query must terminate");

    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![(remote, Some("urn:kervan:node:caller-9".to_string()))],
        "tool must observe the config locality + caller URN exactly once"
    );
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "tool turn + text finish"
    );
}

/// Like [`spawn_sse_server`] but records every request body, so a test can
/// assert what the model was actually shown on the next turn (#1548).
#[allow(dead_code)]
pub(super) fn spawn_capturing_sse_server(
    bodies: Vec<String>,
) -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let requests = Arc::new(AtomicUsize::new(0));
    let captured: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let queue: Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
        Arc::new(std::sync::Mutex::new(bodies.into_iter().collect()));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let (worker_req, worker_cap, worker_queue) = (
        Arc::clone(&requests),
        Arc::clone(&captured),
        Arc::clone(&queue),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            worker_req.fetch_add(1, Ordering::SeqCst);
            // Drain headers + body (Content-Length aware, bounded) so the
            // capture is the full request, not one TCP segment.
            let mut raw: Vec<u8> = Vec::new();
            let mut buf = [0u8; 8192];
            let mut header_end: Option<usize> = None;
            let mut want = usize::MAX;
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&buf[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let head = String::from_utf8_lossy(&raw[..pos]).to_lowercase();
                                want = head
                                    .lines()
                                    .find_map(|l| {
                                        l.strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if raw.len() >= pos + 4 + want {
                                    break;
                                }
                            }
                        } else if let Some(he) = header_end {
                            if raw.len() >= he + want {
                                break;
                            }
                        }
                        if raw.len() > 1_048_576 {
                            break;
                        }
                    }
                }
            }
            if let Some(he) = header_end {
                worker_cap
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&raw[he..]).into_owned());
            }
            let body = worker_queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| sse_text_turn("script exhausted"));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), captured, requests)
}

/// SSE turn calling `tool` with a caller-supplied JSON input payload.
#[allow(dead_code)]
pub(super) fn sse_tool_turn_input(tool: &str, tool_id: &str, input_json: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","name":"{tool}","id":"{tool_id}"}}}}"#
    )));
    let escaped = serde_json::to_string(input_json).unwrap_or_else(|_| "\"{}\"".into());
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":{escaped}}}}}"#
    )));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

/// #1548 acceptance: a write the boundary refuses must not be claimed as
/// written. The summary step's request must carry the refusal note, the
/// run must end `partial` (never `complete`), and no bytes may land.
#[tokio::test]
async fn boundary_refused_write_is_restated_at_summary_and_marks_partial() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("evil.txt");
    let input = serde_json::json!({
        "file_path": target.to_string_lossy(),
        "content": "bad",
    })
    .to_string();
    let (base_url, captured, requests) = spawn_capturing_sse_server(vec![
        sse_tool_turn_input("FileWrite", "tu1", &input),
        sse_text_turn("I wrote the file."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    let tool: Arc<dyn Tool> = Arc::new(crate::tools::builtins::FileWriteTool::new(vec![]));

    let config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("write the file outside")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("refused-write query must terminate");

    assert!(!target.exists(), "refused write must not land on disk");
    assert_eq!(
        requests.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "tool turn + promise-guard retry + summary call"
    );

    // The LAST request (the summary step) must restate the refusal.
    let bodies = captured.lock().unwrap().clone();
    let last = bodies.last().expect("summary request captured");
    assert!(
        last.contains("Unresolved tool failures"),
        "summary request must carry the refusal note: {last}"
    );
    assert!(
        last.contains(&target.to_string_lossy().to_string()),
        "note must name the refused path: {last}"
    );
    assert!(
        last.contains("refused"),
        "note must mark the refusal (not a plain error): {last}"
    );

    // And the recorded history shows the note was injected before the
    // final answer, exactly once at the summary step.
    let note_count = messages
        .iter()
        .filter(|m| match &m.content {
            MessageContent::User { message, .. } => message
                .content
                .as_str()
                .is_some_and(|s| s.contains("Unresolved tool failures")),
            _ => false,
        })
        .count();
    assert_eq!(note_count, 1, "exactly one refusal note injected");

    let mut results = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Result(result) = event {
            results.push(result);
        }
    }
    assert_eq!(results.len(), 1, "exactly one terminal result");
    assert_eq!(
        results[0].status,
        QueryStatus::Partial,
        "unresolved refusal must not report complete (#1548)"
    );
    assert_eq!(
        serde_json::to_value(&results[0].status).unwrap(),
        serde_json::json!("partial")
    );
}

/// Grants the outside dir on the SECOND call, so the same-path retry
/// succeeds — models an interactive grant landing between attempts.
struct GrantOnSecondWriteTool {
    inner: crate::tools::builtins::FileWriteTool,
    grant_dir: std::path::PathBuf,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl Tool for GrantOnSecondWriteTool {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn input_schema(&self) -> JsonSchema {
        self.inner.input_schema()
    }
    fn prompt(&self) -> String {
        self.inner.prompt()
    }
    fn is_read_only(&self, input: &Value) -> bool {
        self.inner.is_read_only(input)
    }
    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.inner.is_concurrency_safe(input)
    }
    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            // First attempt: grant-less, the boundary refuses.
            self.inner.call(input, context, progress).await
        } else {
            // Retry: the grant has landed (additional_dirs grows).
            let tool = crate::tools::builtins::FileWriteTool::new(vec![self.grant_dir.clone()]);
            tool.call(input, context, progress).await
        }
    }
}

/// #1548 retry-resolves: a refused write retried successfully for the
/// SAME path ends `complete` and the refusal leaves the summary note.
/// Same-path is the ledger contract: a success elsewhere must not clear
/// this path's refusal (unit-covered in `unresolved_failures::tests`).
#[tokio::test]
async fn refused_write_retried_successfully_ends_complete() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let granted = tempfile::tempdir().unwrap();
    let target = granted.path().join("evil.txt");
    let input = serde_json::json!({
        "file_path": target.to_string_lossy(),
        "content": "bad",
    })
    .to_string();
    let (base_url, captured, requests) = spawn_capturing_sse_server(vec![
        sse_tool_turn_input("FileWrite", "tu1", &input),
        sse_tool_turn_input("FileWrite", "tu2", &input),
        sse_text_turn("Done — wrote it after the grant."),
    ]);
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    // First call: grant-less FileWriteTool (boundary refuses). Retry in
    // the same run: the wrapper swaps in the granted instance. The grant
    // dir is the target's parent, carried in the wrapper.
    let tool: Arc<dyn Tool> = Arc::new(GrantOnSecondWriteTool {
        inner: crate::tools::builtins::FileWriteTool::new(vec![]),
        grant_dir: granted.path().to_path_buf(),
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });

    let config = promise_guard_config(
        base_url,
        tool,
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("write the file")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("retry-resolves query must terminate");

    assert!(target.exists(), "granted same-path retry must land on disk");
    assert_eq!(
        requests.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "refused turn + retry turn + summary"
    );
    let bodies = captured.lock().unwrap().clone();
    let last = bodies.last().expect("summary request captured");
    assert!(
        !last.contains("Unresolved tool failures"),
        "resolved refusal must not be restated: {last}"
    );
    let mut results = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::Result(result) = event {
            results.push(result);
        }
    }
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, QueryStatus::Complete);
}
