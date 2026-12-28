//! `ProjectTool(operation: "remove")` — split out of `project_tool_tests.rs`
//! so that grandfathered test file stays at its reviewed cap (#788 B).

#[cfg(test)]
mod tests {
    use super::super::project_tool::*;
    use crate::engine::projects::ProjectRegistry;
    use crate::tools::trait_def::*;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::tempdir;

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
    }

    fn make_ctx(path: &std::path::Path) -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd: path.to_path_buf(),
            model: "test".into(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 100_000,
            auto_compact_threshold_ratio: 0.8,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    fn create_test_tool(dir: &std::path::Path) -> (ProjectTool, Arc<ProjectRegistry>) {
        let file = dir.join("projects.json");
        let reg = Arc::new(ProjectRegistry::new_with_path(file));
        reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));
        let tool = ProjectTool::new(Arc::clone(&reg));
        (tool, reg)
    }

    /// Removal mutates registry state, so it must not be classified read-only
    /// or concurrency-safe: headless engines rely on that to prompt or fail
    /// closed instead of silently removing a project.
    #[tokio::test]
    async fn test_remove_is_not_read_only_and_prompts() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let input = json!({ "operation": "remove", "project_id": "123" });

        assert!(!tool.is_read_only(&input));
        assert!(!tool.is_concurrency_safe(&input));
        match tool.check_permissions(&input, &ctx).await {
            ToolPermissionCheckResult::Ask { .. } => {}
            other => panic!("Expected Ask for remove operation, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_remove_is_state_only_and_fails_closed() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let dir = temp.path().join("workspace");
        std::fs::create_dir_all(&dir).unwrap();

        let reg_res = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": dir.to_string_lossy(),
                    "description": "Removable"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        let id = reg_res.data["project"]["id"].as_str().unwrap().to_string();

        // A unique prefix resolves to the same entry.
        let removed = tool
            .call(
                json!({ "operation": "remove", "project_id": &id[..4] }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(removed.data["removed"], true);
        assert_eq!(removed.data["project"]["id"], id);
        assert!(dir.is_dir(), "removal never deletes the directory");
        assert!(reg.list().await.is_empty());

        // A second removal must fail closed, not claim success.
        let err = tool
            .call(
                json!({ "operation": "remove", "project_id": id }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::ExecutionFailed(_)));

        // Missing project_id is a usage error.
        let err = tool
            .call(json!({ "operation": "remove" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::ExecutionFailed(_)));
    }

    /// Regression (#1439): a fallback `ProjectTool` registry with no team
    /// manager attached must refuse `remove` rather than skip the guard.
    #[tokio::test]
    async fn test_remove_fails_closed_when_registry_has_no_team_manager() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("projects.json");
        let reg = Arc::new(ProjectRegistry::new_with_path(file.clone()));
        let tool = ProjectTool::new(Arc::clone(&reg));
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let project = reg
            .register("/workspace/live".to_string(), "Live".to_string())
            .await
            .unwrap();

        let err = tool
            .call(
                json!({ "operation": "remove", "project_id": project.id }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        let ToolError::ExecutionFailed(message) = err else {
            panic!("expected ExecutionFailed for unguarded registry");
        };
        assert!(
            message.contains("team manager is not attached"),
            "{message}"
        );
        assert_eq!(reg.list().await.len(), 1);

        reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));
        let removed = tool
            .call(
                json!({ "operation": "remove", "project_id": project.id }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(removed.data["removed"], true);
    }
}
