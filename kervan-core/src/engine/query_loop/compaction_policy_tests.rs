//! Loop-level compaction policy regressions (#1166/#1170).

use super::turn_loop_control_tests::{
    make_loop_config, spawn_sse_server, sse_text_turn, user_text_message, TempHome,
};
use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::token_counter::TokenCounter;

/// #1166: a blocking-budget compaction that cannot lower the token estimate
/// must terminate the loop with an operator-visible `compact_no_progress`
/// error (and Error terminal Result) instead of silently continuing into an
/// over-budget API call.
#[tokio::test]
async fn blocking_budget_no_progress_terminates_with_compact_no_progress_error() {
    let _home = TempHome::new();
    // A summary larger than the tiny history guarantees no token drop.
    let long_summary = "s".repeat(400);
    let (base_url, script) = spawn_sse_server(vec![sse_text_turn(&long_summary)]);
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("hello"), user_text_message("world")];
    let mut config = make_loop_config();
    config.context_window = 1;
    config.token_counter = Arc::new(tokio::sync::Mutex::new(TokenCounter::new(1, 0.7)));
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
    .expect("blocking no-progress compaction must terminate");

    let mut error_codes = Vec::new();
    let mut terminal_status = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            EngineEvent::Error(err) => error_codes.push(err.code),
            EngineEvent::Result(result) => terminal_status = Some(result.status),
            _ => {}
        }
    }
    assert!(
        error_codes.iter().any(|code| code == "compact_no_progress"),
        "expected compact_no_progress error, got {error_codes:?}"
    );
    assert_eq!(terminal_status, Some(QueryStatus::Error));
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the failed summary call may run; the over-budget request is not sent"
    );
}
