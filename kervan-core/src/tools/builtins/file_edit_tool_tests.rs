//! Unit tests for `FileEditTool` (sibling file per the `cron_tool_tests`
//! pattern; keeps the tool source under the 300-line target).

#[cfg(test)]
mod tests {
    use super::super::file_edit_tool::*;
    use crate::tools::trait_def::*;
    use async_trait::async_trait;
    use serde_json::{json, Value};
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

    #[tokio::test]
    async fn test_edit_replaces_unique_string() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "hello world").unwrap();

        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "old_string": "hello",
                    "new_string": "goodbye"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "goodbye world"
        );
    }

    #[tokio::test]
    async fn test_edit_fails_when_string_not_found() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "hello world").unwrap();

        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "old_string": "nonexistent",
                    "new_string": "replacement"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(result.is_error);
        assert!(result.data["error"].as_str().unwrap().contains("not found"));
    }

    #[tokio::test]
    async fn test_edit_fails_when_string_appears_multiple_times() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "aaa bbb aaa").unwrap();

        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "old_string": "aaa",
                    "new_string": "ccc"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(result.is_error);
        assert!(result.data["error"].as_str().unwrap().contains("2 times"));
        // File should be unchanged
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "aaa bbb aaa");
    }

    #[tokio::test]
    async fn test_edit_path_traversal_rejected() {
        let dir = TempDir::new().unwrap();
        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        // Relative path with '..' escaping cwd should still be rejected
        let result = tool
            .call(
                json!({
                    "file_path": "../../etc/passwd",
                    "old_string": "root",
                    "new_string": "evil"
                }),
                &ctx,
                &progress,
            )
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_edit_rejects_empty_old_string() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        std::fs::write(&file_path, "hello world").unwrap();

        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());

        let result = tool
            .validate_input(
                &json!({
                    "file_path": file_path.to_str().unwrap(),
                    "old_string": "",
                    "new_string": "x"
                }),
                &ctx,
            )
            .await;
        assert!(matches!(result, ValidationResult::Invalid { .. }));
        // File untouched
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "hello world");
    }

    /// Issue #441 finding 1: editing through a symlinked ancestor inside
    /// the workspace must fail closed, leaving the symlink target untouched.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_edit_through_symlinked_ancestor_rejected() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_file = outside.path().join("victim.txt");
        std::fs::write(&outside_file, "keep me").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("assets")).unwrap();

        let tool = FileEditTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let err = tool
            .call(
                json!({
                    "file_path": dir.path().join("assets/victim.txt").to_str().unwrap(),
                    "old_string": "keep",
                    "new_string": "clobbered"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();

        assert!(
            matches!(err, ToolError::Refused(_)),
            "boundary refusal must be typed Refused, got: {err:?}"
        );
        assert!(err.to_string().contains("symlink"));
        assert_eq!(
            std::fs::read_to_string(&outside_file).unwrap(),
            "keep me",
            "the symlink target must stay untouched"
        );
    }

    #[test]
    fn test_file_edit_properties() {
        let tool = FileEditTool::new(vec![]);
        assert_eq!(tool.name(), "FileEdit");
        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
    }
}
