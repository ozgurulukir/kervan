#[cfg(test)]
mod tests {
    use super::super::wake_tool::*;
    use crate::engine::wake::WakeManager;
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

    fn create_test_tool(dir: &std::path::Path) -> WakeTool {
        WakeTool::new(Arc::new(WakeManager::new_with_path(dir.join("wake.json"))))
    }

    #[tokio::test]
    async fn test_wake_tool_metadata() {
        let temp = tempdir().unwrap();
        let tool = create_test_tool(temp.path());

        assert_eq!(tool.name(), "WakeTool");
        let aliases = tool.aliases();
        assert!(aliases.contains(&"wake"));
        assert!(aliases.contains(&"WakeSubscriptionTool"));
        assert!(tool.prompt().contains("'add'"));
        let schema = tool.input_schema();
        assert!(schema.required.unwrap().contains(&"operation".to_string()));
    }

    #[tokio::test]
    async fn test_wake_tool_is_read_only_and_concurrency_safe() {
        let temp = tempdir().unwrap();
        let tool = create_test_tool(temp.path());

        // Every advertised read operation must bypass permission prompts —
        // headless engines fail closed on Ask.
        for op in ["list", "get", "history"] {
            let input = json!({ "operation": op });
            assert!(tool.is_read_only(&input), "op '{op}' must be read-only");
            assert!(
                tool.is_concurrency_safe(&input),
                "op '{op}' must be concurrency-safe"
            );
        }
        // The schema enum must not advertise operations the read-only gate
        // does not cover.
        let schema = tool.input_schema();
        let enum_values = schema.properties.unwrap()["operation"]["enum"]
            .as_array()
            .unwrap()
            .clone();
        for value in &enum_values {
            let input = json!({ "operation": value.as_str().unwrap() });
            if ["list", "get", "history"]
                .iter()
                .any(|op| *op == value.as_str().unwrap())
            {
                assert!(tool.is_read_only(&input));
            } else {
                assert!(!tool.is_read_only(&input), "'{value}' must ask");
            }
        }
    }

    #[tokio::test]
    async fn test_wake_tool_permissions_allow_reads_ask_mutations() {
        let temp = tempdir().unwrap();
        let tool = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());

        let read = tool
            .check_permissions(&json!({ "operation": "history" }), &ctx)
            .await;
        assert!(matches!(read, ToolPermissionCheckResult::Allow { .. }));

        let mutate = tool
            .check_permissions(&json!({ "operation": "add" }), &ctx)
            .await;
        assert!(matches!(mutate, ToolPermissionCheckResult::Ask { .. }));
    }

    #[tokio::test]
    async fn test_wake_tool_add_list_history_remove_roundtrip() {
        let temp = tempdir().unwrap();
        let tool = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());

        let added = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "pr-review",
                    "event_pattern": "team.completed",
                    "prompt": "check the log"
                }),
                &ctx,
                &NoopProgress,
            )
            .await
            .unwrap();
        assert!(!added.is_error);

        let listed = tool
            .call(json!({ "operation": "list" }), &ctx, &NoopProgress)
            .await
            .unwrap();
        assert!(listed.data["subscriptions"].as_array().unwrap().len() == 1);

        let history = tool
            .call(json!({ "operation": "history" }), &ctx, &NoopProgress)
            .await
            .unwrap();
        assert!(history.data["history"].is_array());
        assert_eq!(history.data["fired_total"], 0);

        let removed = tool
            .call(
                json!({ "operation": "remove", "subscription_id": "pr-review" }),
                &ctx,
                &NoopProgress,
            )
            .await
            .unwrap();
        assert_eq!(removed.data["removed"], true);
    }

    #[tokio::test]
    async fn test_wake_tool_unknown_operation_is_an_error() {
        let temp = tempdir().unwrap();
        let tool = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());

        let result = tool
            .call(json!({ "operation": "status" }), &ctx, &NoopProgress)
            .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("Unknown operation"), "got: {error}");
    }
}
