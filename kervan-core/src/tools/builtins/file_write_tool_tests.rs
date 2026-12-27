//! Unit tests for `FileWriteTool` (sibling file per the `cron_tool_tests`
//! pattern; keeps the tool source under the 300-line target).

#[cfg(test)]
mod tests {
    use super::super::file_write_tool::*;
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
    async fn test_write_new_file() {
        let dir = TempDir::new().unwrap();
        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let file_path = dir.path().join("output.txt");
        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "content": "hello world"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "hello world");
    }

    #[tokio::test]
    async fn test_write_accepts_granted_dir() {
        let cwd = TempDir::new().unwrap();
        let granted_root = TempDir::new().unwrap();
        let granted: crate::permissions::GrantedWriteDirs =
            Arc::new(std::sync::RwLock::new(vec![granted_root
                .path()
                .to_path_buf()]));
        let tool = FileWriteTool::new(vec![]).with_granted_dirs(granted);
        let ctx = make_context(cwd.path());
        let progress = NoopProgress;

        let target = granted_root.path().join("granted.txt");
        let result = tool
            .call(
                json!({
                    "file_path": target.to_str().unwrap(),
                    "content": "granted write"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "granted write");
    }

    #[tokio::test]
    async fn test_write_rejects_out_of_cwd_without_grant() {
        let cwd = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(cwd.path());
        let progress = NoopProgress;

        let target = outside.path().join("denied.txt");
        let err = tool
            .call(
                json!({
                    "file_path": target.to_str().unwrap(),
                    "content": "nope"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();

        // A boundary refusal is policy, not a tool malfunction: the typed
        // `Refused` error lets the executor exempt it from health (#1400).
        assert!(
            matches!(err, ToolError::Refused(_)),
            "boundary refusal must be typed Refused, got: {err:?}"
        );
        let message = err.to_string();
        assert!(message.contains("outside the allowed working directories"));
        // The tool-level refusal must carry the same remedy the executor's
        // pre-check would have named, so a direct caller is not left with a
        // bare "no" (#871).
        assert!(
            message.contains("permissions.additional_write_dirs"),
            "write boundary error must name the write knob: {message}"
        );
        assert!(
            !message.contains("permissions.additional_search_dirs"),
            "a write must not suggest the read knob: {message}"
        );
    }

    #[tokio::test]
    async fn test_write_creates_parent_dirs() {
        let dir = TempDir::new().unwrap();
        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let file_path = dir.path().join("a/b/c/deep.txt");
        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "content": "deep content"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "deep content");
    }

    #[tokio::test]
    async fn test_write_overwrites_existing() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("existing.txt");
        std::fs::write(&file_path, "old content").unwrap();

        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "file_path": file_path.to_str().unwrap(),
                    "content": "new content"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "new content");
    }

    #[tokio::test]
    async fn test_write_path_traversal_rejected() {
        let dir = TempDir::new().unwrap();
        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "file_path": "../../etc/evil",
                    "content": "bad"
                }),
                &ctx,
                &progress,
            )
            .await;

        assert!(result.is_err());
    }

    /// Issue #441 finding 1: a symlinked ancestor inside the workspace
    /// (e.g. `assets -> /tmp/outside`) must fail closed — no bytes may
    /// land outside the workspace through it.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_write_through_symlinked_ancestor_rejected() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("assets")).unwrap();

        let tool = FileWriteTool::new(vec![]);
        let ctx = make_context(dir.path());
        let progress = NoopProgress;

        let err = tool
            .call(
                json!({
                    "file_path": dir.path().join("assets/sub/file.txt").to_str().unwrap(),
                    "content": "escape"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();

        assert!(err.to_string().contains("symlink"));
        assert!(
            !outside.path().join("sub").exists(),
            "nothing may be created outside the workspace"
        );
    }

    #[test]
    fn test_file_write_properties() {
        let tool = FileWriteTool::new(vec![]);
        assert_eq!(tool.name(), "FileWrite");
        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
    }
}
