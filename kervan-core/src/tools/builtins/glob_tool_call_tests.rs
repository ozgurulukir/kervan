//! Tool-level `GlobTool` tests: properties, `call` payloads, `validate_input`
//! and the granted-directory boundary rule. Split out of `glob_tool_tests.rs`
//! to stay under the file-length ratchet (issue #634).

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

#[test]
fn test_glob_tool_properties() {
    let tool = GlobTool::new();
    assert_eq!(tool.name(), "GlobTool");
    assert_eq!(tool.aliases(), vec!["Glob", "FindFiles"]);
    assert!(tool.is_read_only(&json!({})));
    assert!(tool.is_concurrency_safe(&json!({})));
}

#[tokio::test]
async fn test_glob_tool_call_valid() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
    std::fs::write(dir.path().join("lib.rs"), "// lib").unwrap();

    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    let result = tool
        .call(json!({"pattern": "*.rs"}), &ctx, &progress)
        .await
        .unwrap();

    assert!(!result.is_error);
    assert_eq!(result.data["count"], 2);
    assert!(!result.data["truncated"].as_bool().unwrap());
}

#[tokio::test]
async fn test_glob_tool_call_invalid_pattern() {
    let dir = TempDir::new().unwrap();
    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    let result = tool
        .call(json!({"pattern": "[invalid"}), &ctx, &progress)
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn test_glob_tool_validate_missing_pattern() {
    let tool = GlobTool::new();
    let dir = TempDir::new().unwrap();
    let ctx = make_context(dir.path());

    let result = tool.validate_input(&json!({}), &ctx).await;
    assert!(matches!(result, ValidationResult::Invalid { .. }));
}

#[tokio::test]
async fn test_glob_tool_validate_empty_pattern() {
    let tool = GlobTool::new();
    let dir = TempDir::new().unwrap();
    let ctx = make_context(dir.path());

    let result = tool.validate_input(&json!({"pattern": ""}), &ctx).await;
    assert!(matches!(result, ValidationResult::Invalid { .. }));
}

#[tokio::test]
async fn test_glob_tool_with_path_param() {
    let dir = TempDir::new().unwrap();
    let sub = dir.path().join("subdir");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("test.rs"), "// test").unwrap();
    std::fs::write(dir.path().join("root.rs"), "// root").unwrap();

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

    assert!(!result.is_error);
    assert_eq!(result.data["count"], 1);
}

#[tokio::test]
async fn test_glob_tool_rejects_path_outside_cwd() {
    let dir = TempDir::new().unwrap();
    let tool = GlobTool::new();
    let ctx = make_context(dir.path());
    let progress = NoopProgress;

    for path in ["../../etc", "/tmp", "../.."] {
        let result = tool
            .call(json!({"pattern": "*", "path": path}), &ctx, &progress)
            .await;
        assert!(result.is_err(), "expected rejection for path {:?}", path);
    }
}

#[tokio::test]
async fn test_glob_tool_accepts_granted_dir() {
    let project = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    std::fs::write(other.path().join("granted.txt"), "content").unwrap();

    // With the directory granted (config knob / Always-allow), a path
    // outside the project cwd is accepted; without it, rejected.
    let tool = GlobTool::with_granted_dirs(Arc::new(std::sync::RwLock::new(vec![other
        .path()
        .to_path_buf()])));
    let ctx = make_context(project.path());
    let progress = NoopProgress;

    let result = tool
        .call(
            json!({"pattern": "*.txt", "path": other.path().to_str().unwrap()}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(result.data["count"], 1);

    let locked = GlobTool::new();
    assert!(
        locked
            .call(
                json!({"pattern": "*.txt", "path": other.path().to_str().unwrap()}),
                &ctx,
                &progress,
            )
            .await
            .is_err(),
        "ungranted out-of-cwd path must still be rejected"
    );
}
