//! Regression coverage for moving the glob walk onto tokio's blocking pool
//! (issue #634). The pure `glob_search` algorithm lives in
//! `glob_search_tests.rs` and the tool-level `call` payloads in
//! `glob_tool_call_tests.rs`; this module covers the `spawn_blocking` hop.

use super::*;
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;

struct NoopProgress;

#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

fn make_context(cwd: &std::path::Path) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: cwd.to_path_buf(),
        model: "test".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

/// Every owned input of the walk must cross the thread hop unchanged.
///
/// `base` (`path`) deliberately differs from `cwd`, and the only match lives
/// underneath `base`, so this test fails if the offload:
/// - drops `pattern` (no matches at all),
/// - drops or replaces `base` with `cwd` (accounts `root_level.rs` instead),
/// - drops or replaces `cwd` with `base` (returns `inner.rs` instead of
///   `subdir/inner.rs`),
/// - reports the walk's result without unwrapping the join handle.
#[tokio::test]
async fn test_glob_tool_call_offload_preserves_every_input() {
    let dir = TempDir::new().unwrap();
    let sub = dir.path().join("subdir");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.path().join("root_level.rs"), "// root").unwrap();
    std::fs::write(sub.join("inner.rs"), "// inner").unwrap();

    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    let result = tool
        .call(
            json!({"pattern": "*.rs", "path": "subdir"}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    assert_eq!(result.data["count"], 1);
    let files: Vec<String> = serde_json::from_value(result.data["files"].clone()).unwrap();
    let expected = std::path::PathBuf::from("subdir")
        .join("inner.rs")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        files,
        vec![expected],
        "results must be relative to cwd and scoped to the `path` base"
    );
    assert!(!result.data["truncated"].as_bool().unwrap());
}

/// A `ToolError` raised inside the blocking closure must come back out of the
/// hop unchanged, not be flattened into an empty successful result.
#[tokio::test]
async fn test_glob_tool_call_offload_propagates_inner_error() {
    let dir = TempDir::new().unwrap();
    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    let err = tool
        .call(json!({"pattern": "[invalid"}), &ctx, &progress)
        .await
        .expect_err("invalid glob pattern must fail");
    assert!(
        format!("{}", err).contains("Invalid glob"),
        "inner error must survive the hop, got: {}",
        err
    );
}

/// A panic inside the blocking closure surfaces as a `JoinError`. It must be
/// mapped to `ToolError::ExecutionFailed`: `.unwrap()`ing the join handle
/// would panic the tool call instead, and swallowing the error would report
/// "no matches" for a walk that never completed.
#[tokio::test]
async fn test_offload_blocking_maps_panic_to_tool_error() {
    let outcome = offload_blocking(|| -> Result<GlobResult, ToolError> {
        panic!("simulated glob task panic");
    })
    .await;

    let err = outcome.expect_err("a panicking blocking task must not look like success");
    assert!(
        matches!(err, ToolError::ExecutionFailed(_)),
        "expected ExecutionFailed, got: {:?}",
        err
    );
    assert!(
        format!("{}", err).contains("panicked"),
        "the JoinError must be reported, got: {}",
        err
    );
}

/// The walk must actually leave the awaiting thread — that is the point of the
/// change. `spawn_blocking` never runs its closure on the thread that awaits
/// it, so the ids must differ.
#[tokio::test]
async fn test_offload_blocking_runs_on_a_dedicated_thread() {
    let caller = std::thread::current().id();
    let worker = offload_blocking(move || std::thread::current().id())
        .await
        .unwrap();

    assert_ne!(
        caller, worker,
        "blocking work ran on the awaiting thread, so the walk was not offloaded"
    );
}

/// End-to-end scheduling guard: with a blocking pool of exactly one thread that
/// is already occupied, an offloaded walk cannot start and `call` must not
/// return. If `GlobTool::call` ever goes back to calling `glob_search` inline,
/// the walk finishes immediately and this assertion fails.
#[test]
fn test_glob_tool_call_waits_for_the_blocking_pool() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("only.rs"), "// only").unwrap();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (busy_tx, busy_rx) = std::sync::mpsc::channel::<()>();
    rt.spawn_blocking(move || {
        busy_tx.send(()).unwrap();
        let _ = release_rx.recv();
    });
    // The single blocking thread is now occupied, so any offloaded walk queues.
    busy_rx.recv().unwrap();

    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    let outcome = rt.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            tool.call(json!({"pattern": "*.rs"}), &ctx, &progress),
        )
        .await
    });

    release_tx.send(()).unwrap();
    rt.shutdown_timeout(std::time::Duration::from_secs(5));

    assert!(
        outcome.is_err(),
        "GlobTool::call returned while the blocking pool was saturated, so the walk ran on the \
         async runtime instead of the blocking pool"
    );
}
