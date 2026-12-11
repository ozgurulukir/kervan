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

    // (has_tools, is_first_turn, user_is_question, text_chars)
    // A mid-task text-only final answer never nudges.
    assert!(!state.should_nudge_for_promise(true, false, false, 40));
    assert!(messages.is_empty());

    // A first-turn short reply to a task nudges exactly once.
    assert!(state.should_nudge_for_promise(true, true, false, 40));
    inject_promise_without_tool_nudge(&mut messages);
    assert_eq!(messages.len(), 1);
    assert!(matches!(&messages[0].content, MessageContent::User { .. }));

    // The guard is spent: a second text-only turn completes normally.
    assert!(!state.should_nudge_for_promise(true, true, false, 40));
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
