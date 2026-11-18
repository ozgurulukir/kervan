#[cfg(test)]
mod tests {
    use super::super::cron_tool::*;
    use crate::engine::cron::CronManager;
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

    fn create_test_tool(dir: &std::path::Path) -> (CronTool, Arc<CronManager>) {
        let file = dir.join("cron.json");
        let cron = Arc::new(CronManager::new_with_path(file));
        let tool = CronTool::new(Arc::clone(&cron));
        (tool, cron)
    }

    #[tokio::test]
    async fn test_cron_tool_metadata() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());

        assert_eq!(tool.name(), "CronTool");
        let aliases = tool.aliases();
        assert!(aliases.contains(&"cron"));
        assert!(aliases.contains(&"schedule"));
        assert!(aliases.contains(&"reminder"));
        assert!(aliases.contains(&"ScheduleTool"));

        let schema = tool.input_schema();
        assert_eq!(schema.schema_type, "object");
        assert!(schema.required.unwrap().contains(&"operation".to_string()));
        assert!(!tool.prompt().is_empty());
    }

    #[tokio::test]
    async fn test_cron_tool_is_read_only_and_concurrency_safe() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());

        // Read-only operations
        assert!(tool.is_read_only(&json!({ "operation": "list" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "list" })));
        assert!(tool.is_read_only(&json!({ "operation": "LIST" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "List" })));

        // Mutating operations
        assert!(!tool.is_read_only(
            &json!({ "operation": "add", "name": "test", "schedule": "every 1h", "prompt": "hi" })
        ));
        assert!(!tool.is_concurrency_safe(
            &json!({ "operation": "add", "name": "test", "schedule": "every 1h", "prompt": "hi" })
        ));

        assert!(!tool.is_read_only(&json!({ "operation": "remove", "job_id": "123" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "remove", "job_id": "123" })));

        assert!(!tool.is_read_only(&json!({ "operation": "toggle", "job_id": "123" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "toggle", "job_id": "123" })));

        // Missing / unknown operations
        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
        assert!(!tool.is_read_only(&json!({ "operation": "delete" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "delete" })));
    }

    #[tokio::test]
    async fn test_cron_tool_check_permissions() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());

        let res_list = tool
            .check_permissions(&json!({ "operation": "list" }), &ctx)
            .await;
        match res_list {
            ToolPermissionCheckResult::Allow { .. } => {}
            _ => panic!("Expected Allow for list operation"),
        }

        let res_add = tool
            .check_permissions(
                &json!({ "operation": "add", "name": "a", "schedule": "every 1h", "prompt": "p" }),
                &ctx,
            )
            .await;
        match res_add {
            ToolPermissionCheckResult::Ask { message, .. } => {
                assert!(message.contains("add"));
            }
            _ => panic!("Expected Ask for add operation"),
        }
    }

    #[tokio::test]
    async fn test_cron_tool_crud_lifecycle() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // 1. Initial list should be empty
        let list_res = tool
            .call(json!({ "operation": "list" }), &ctx, &progress)
            .await
            .unwrap();
        assert!(!list_res.is_error);
        assert_eq!(list_res.data["count"], 0);
        assert_eq!(list_res.data["jobs"].as_array().unwrap().len(), 0);

        // 2. Add first job (interval). The job cwd must be a real
        // directory (#461 finding 4): the fixture creates one.
        let job_dir = temp.path().join("apps/core");
        std::fs::create_dir_all(&job_dir).unwrap();
        let add_res1 = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "hourly-health-check",
                    "schedule": "every 1h",
                    "prompt": "Run cargo check and check for warnings",
                    "cwd": job_dir.to_string_lossy()
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!add_res1.is_error);
        assert_eq!(add_res1.data["created"], true);
        let id1 = add_res1.data["job_id"].as_str().unwrap().to_string();
        assert_eq!(id1.len(), 8);
        assert_eq!(add_res1.data["job"]["name"], "hourly-health-check");
        assert_eq!(add_res1.data["job"]["schedule"], "every 1h");
        assert_eq!(
            add_res1.data["job"]["cwd"],
            job_dir.to_string_lossy().as_ref()
        );

        // 3. Add second job (daily)
        let add_res2 = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "daily-report",
                    "schedule": "daily 09:00",
                    "prompt": "Generate daily git commit summary"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!add_res2.is_error);
        let id2 = add_res2.data["job_id"].as_str().unwrap().to_string();

        // 4. List returns 2 jobs
        let list_res2 = tool
            .call(json!({ "operation": "list" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_res2.data["count"], 2);

        // 5. Toggle job 1 to disabled
        let toggle_res = tool
            .call(
                json!({ "operation": "toggle", "job_id": &id1 }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(toggle_res.data["toggled"], true);
        assert_eq!(toggle_res.data["enabled"], false);

        // 6. Toggle job 1 back to enabled
        let toggle_res2 = tool
            .call(
                json!({ "operation": "toggle", "job_id": &id1 }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(toggle_res2.data["toggled"], true);
        assert_eq!(toggle_res2.data["enabled"], true);

        // 7. Remove job 1
        let remove_res = tool
            .call(
                json!({ "operation": "remove", "job_id": &id1 }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(remove_res.data["removed"], true);
        assert_eq!(remove_res.data["job_id"], id1);

        // 8. List returns 1 remaining job
        let list_res3 = tool
            .call(json!({ "operation": "list" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_res3.data["count"], 1);
        assert_eq!(list_res3.data["jobs"][0]["id"], id2);
    }

    #[tokio::test]
    async fn test_cron_tool_default_cwd() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let session_dir = temp.path().join("my-project");
        std::fs::create_dir_all(&session_dir).unwrap();
        let ctx = make_ctx(&session_dir);
        let progress = NoopProgress;

        let add_res = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "auto-cwd-job",
                    "schedule": "every 30m",
                    "prompt": "Test auto cwd"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert_eq!(add_res.data["created"], true);
        assert_eq!(
            add_res.data["job"]["cwd"],
            session_dir.to_string_lossy().to_string()
        );
    }

    #[tokio::test]
    async fn test_cron_tool_validation_errors() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // Missing operation
        let err1 = tool.call(json!({}), &ctx, &progress).await.unwrap_err();
        assert!(matches!(err1, ToolError::ExecutionFailed(_)));

        // Unknown operation
        let err2 = tool
            .call(json!({ "operation": "clear_all" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err2, ToolError::ExecutionFailed(_)));

        // Add with missing name
        let err3 = tool
            .call(
                json!({ "operation": "add", "schedule": "every 1h", "prompt": "test" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err3, ToolError::ExecutionFailed(_)));

        // Add with missing prompt
        let err4 = tool
            .call(
                json!({ "operation": "add", "name": "job1", "schedule": "every 1h" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err4, ToolError::ExecutionFailed(_)));

        // Add with missing schedule
        let err5 = tool
            .call(
                json!({ "operation": "add", "name": "job1", "prompt": "test" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err5, ToolError::ExecutionFailed(_)));

        // Add with invalid schedule
        let err6 = tool
            .call(
                json!({ "operation": "add", "name": "job1", "schedule": "tomorrow at 5pm", "prompt": "test" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        match err6 {
            ToolError::ExecutionFailed(msg) => {
                assert!(msg.contains("Failed to schedule cron job"));
                assert!(msg.contains("every <duration>"));
            }
            _ => panic!("Expected ExecutionFailed with actionable message"),
        }

        // Add with interval < 60 seconds
        let err7 = tool
            .call(
                json!({ "operation": "add", "name": "job1", "schedule": "every 30s", "prompt": "test" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err7, ToolError::ExecutionFailed(_)));

        // Remove with missing job_id
        let err8 = tool
            .call(json!({ "operation": "remove" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err8, ToolError::ExecutionFailed(_)));

        // Remove non-existent job_id
        let err9 = tool
            .call(
                json!({ "operation": "remove", "job_id": "nonexistent" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        match err9 {
            ToolError::ExecutionFailed(msg) => {
                assert!(msg.contains("No cron job found with ID or name 'nonexistent'"));
            }
            _ => panic!("Expected ExecutionFailed"),
        }

        // Toggle with missing job_id
        let err10 = tool
            .call(json!({ "operation": "toggle" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err10, ToolError::ExecutionFailed(_)));

        // Toggle non-existent job_id
        let err11 = tool
            .call(
                json!({ "operation": "toggle", "job_id": "nonexistent" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        match err11 {
            ToolError::ExecutionFailed(msg) => {
                assert!(msg.contains("No cron job found with ID or name 'nonexistent'"));
            }
            _ => panic!("Expected ExecutionFailed"),
        }
    }

    #[tokio::test]
    async fn test_cron_tool_case_insensitivity_and_aliases() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // Add with aliases: job_name, instructions, interval, path.
        // The aliased "path" must be a real directory (#461 finding 4).
        let alias_dir = temp.path().join("teams");
        std::fs::create_dir_all(&alias_dir).unwrap();
        let add_res = tool
            .call(
                json!({
                    "operation": "ADD",
                    "job_name": "alias-job",
                    "interval": "weekly mon 10:00",
                    "instructions": "Weekly team status sync",
                    "path": alias_dir.to_string_lossy()
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(add_res.data["created"], true);
        let id = add_res.data["job_id"].as_str().unwrap();

        // Toggle with 'id' alias and uppercase 'TOGGLE'
        let toggle_res = tool
            .call(
                json!({
                    "operation": "TOGGLE",
                    "id": id
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(toggle_res.data["toggled"], true);
        assert_eq!(toggle_res.data["enabled"], false);

        // List with 'List'
        let list_res = tool
            .call(json!({ "operation": "List" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_res.data["count"], 1);

        // Remove with 'id' alias and uppercase 'REMOVE'
        let remove_res = tool
            .call(
                json!({
                    "operation": "REMOVE",
                    "id": id
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(remove_res.data["removed"], true);
    }

    #[tokio::test]
    async fn test_cron_tool_get_and_flexible_id_resolution() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // Add two jobs
        let add1 = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "security-audit",
                    "schedule": "every 2h",
                    "prompt": "Run security check"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        let id1 = add1.data["job_id"].as_str().unwrap().to_string();

        let add2 = tool
            .call(
                json!({
                    "operation": "add",
                    "name": "performance-bench",
                    "schedule": "daily 03:00",
                    "prompt": "Run benchmarks"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        let id2 = add2.data["job_id"].as_str().unwrap().to_string();

        // 1. Get by exact ID
        let get1 = tool
            .call(
                json!({ "operation": "get", "job_id": &id1 }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get1.data["found"], true);
        assert_eq!(get1.data["job"]["name"], "security-audit");

        // 2. Get by uppercase ID
        let get_upper = tool
            .call(
                json!({ "operation": "get", "query": id1.to_ascii_uppercase() }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_upper.data["found"], true);
        assert_eq!(get_upper.data["job"]["id"], id1);

        // 3. Get by '#' prefixed ID
        let get_hash = tool
            .call(
                json!({ "operation": "get", "id": format!("#{}", id2) }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_hash.data["found"], true);
        assert_eq!(get_hash.data["job"]["name"], "performance-bench");

        // 4. Get by 4-char prefix
        let get_prefix = tool
            .call(
                json!({ "operation": "get", "query": &id1[..4] }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_prefix.data["found"], true);
        assert_eq!(get_prefix.data["job"]["id"], id1);

        // 5. Get by exact job name
        let get_by_name = tool
            .call(
                json!({ "operation": "get", "name": "performance-bench" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_by_name.data["found"], true);
        assert_eq!(get_by_name.data["job"]["id"], id2);

        // 6. List with query filter
        let list_filtered = tool
            .call(
                json!({ "operation": "list", "query": "audit" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(list_filtered.data["count"], 1);
        assert_eq!(list_filtered.data["jobs"][0]["name"], "security-audit");

        // 7. Toggle by job name
        let toggle_by_name = tool
            .call(
                json!({ "operation": "toggle", "name": "security-audit" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(toggle_by_name.data["toggled"], true);
        assert_eq!(toggle_by_name.data["enabled"], false);

        // 8. Remove by prefix
        let remove_by_prefix = tool
            .call(
                json!({ "operation": "remove", "id": &id2[..4] }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(remove_by_prefix.data["removed"], true);
        assert_eq!(remove_by_prefix.data["job_id"], id2);

        // 9. List returns 1 remaining job
        let list_after = tool
            .call(json!({ "operation": "list" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_after.data["count"], 1);
        assert_eq!(list_after.data["jobs"][0]["id"], id1);
    }
}
