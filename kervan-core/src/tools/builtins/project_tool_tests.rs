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
        let tool = ProjectTool::new(Arc::clone(&reg));
        (tool, reg)
    }

    #[tokio::test]
    async fn test_project_tool_metadata() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());

        assert_eq!(tool.name(), "ProjectTool");
        let aliases = tool.aliases();
        assert!(aliases.contains(&"projects"));
        assert!(aliases.contains(&"workspace"));
        assert!(aliases.contains(&"ProjectListTool"));

        let schema = tool.input_schema();
        assert_eq!(schema.schema_type, "object");
        assert!(schema.required.unwrap().contains(&"operation".to_string()));
        assert!(!tool.prompt().is_empty());
    }

    #[tokio::test]
    async fn test_project_tool_is_read_only_and_concurrency_safe() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());

        // Read-only operations
        assert!(tool.is_read_only(&json!({ "operation": "list" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "list" })));

        assert!(tool.is_read_only(&json!({ "operation": "get", "query": "backend" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "get", "query": "backend" })));

        // Mutating operations
        assert!(!tool.is_read_only(&json!({ "operation": "register", "cwd": "/tmp" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "register", "cwd": "/tmp" })));

        assert!(!tool.is_read_only(&json!({ "operation": "update", "project_id": "123" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "update", "project_id": "123" })));

        // Missing / unknown operations
        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
        assert!(!tool.is_read_only(&json!({ "operation": "delete" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "delete" })));
    }

    #[tokio::test]
    async fn test_project_tool_check_permissions() {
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

        let res_get = tool
            .check_permissions(&json!({ "operation": "get", "query": "test" }), &ctx)
            .await;
        match res_get {
            ToolPermissionCheckResult::Allow { .. } => {}
            _ => panic!("Expected Allow for get operation"),
        }

        let res_register = tool
            .check_permissions(&json!({ "operation": "register", "cwd": "/tmp" }), &ctx)
            .await;
        match res_register {
            ToolPermissionCheckResult::Ask { .. } => {}
            _ => panic!("Expected Ask for register operation"),
        }
    }

    #[tokio::test]
    async fn test_project_tool_crud_lifecycle() {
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
        assert_eq!(list_res.data["projects"].as_array().unwrap().len(), 0);

        // 2. Register first project
        let reg_res1 = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": "/workspace/apps/backend-api",
                    "description": "Backend Core Service"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!reg_res1.is_error);
        assert_eq!(reg_res1.data["registered"], true);
        let id1 = reg_res1.data["project"]["id"].as_str().unwrap().to_string();
        assert_eq!(id1.len(), 8);

        // 3. Register second project
        let reg_res2 = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": "/workspace/apps/web-client",
                    "description": "Frontend React Dashboard"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!reg_res2.is_error);
        let id2 = reg_res2.data["project"]["id"].as_str().unwrap().to_string();

        // 4. List should return 2 projects
        let list_res2 = tool
            .call(json!({ "operation": "list" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_res2.data["count"], 2);

        // 5. Get by ID prefix
        let get_id = tool
            .call(
                json!({ "operation": "get", "query": &id1[..4] }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_id.data["found"], true);
        assert_eq!(get_id.data["project"]["id"], id1);

        // 6. Get by folder basename ("web-client")
        let get_base = tool
            .call(
                json!({ "operation": "get", "query": "web-client" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_base.data["project"]["id"], id2);

        // 7. Get by description substring ("React")
        let get_desc = tool
            .call(
                json!({ "operation": "get", "query": "React" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_desc.data["project"]["id"], id2);

        // 8. Update description of project 1
        let update_res = tool
            .call(
                json!({
                    "operation": "update",
                    "project_id": &id1,
                    "description": "Updated Backend Microservice"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(update_res.data["updated"], true);
        assert_eq!(
            update_res.data["description"],
            "Updated Backend Microservice"
        );

        // 9. Verify updated description via get
        let get_updated = tool
            .call(
                json!({ "operation": "get", "query": &id1 }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(
            get_updated.data["project"]["description"],
            "Updated Backend Microservice"
        );
    }

    #[tokio::test]
    async fn test_project_tool_default_cwd_and_desc() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let project_dir = temp.path().join("my-awesome-service");
        std::fs::create_dir_all(&project_dir).unwrap();
        let ctx = make_ctx(&project_dir);
        let progress = NoopProgress;

        // Register without cwd and description -> inherits from context.cwd
        let reg_res = tool
            .call(json!({ "operation": "register" }), &ctx, &progress)
            .await
            .unwrap();

        assert_eq!(reg_res.data["registered"], true);
        assert_eq!(
            reg_res.data["project"]["cwd"],
            project_dir.to_string_lossy().to_string()
        );
        assert_eq!(reg_res.data["project"]["description"], "my-awesome-service");
    }

    #[tokio::test]
    async fn test_project_tool_errors() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // Missing operation
        let err1 = tool.call(json!({}), &ctx, &progress).await.unwrap_err();
        assert!(matches!(err1, ToolError::ExecutionFailed(_)));

        // Unknown operation
        let err2 = tool
            .call(json!({ "operation": "destroy" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err2, ToolError::ExecutionFailed(_)));

        // Get with missing query
        let err3 = tool
            .call(json!({ "operation": "get" }), &ctx, &progress)
            .await
            .unwrap_err();
        assert!(matches!(err3, ToolError::ExecutionFailed(_)));

        // Get non-existent project
        let err4 = tool
            .call(
                json!({ "operation": "get", "query": "non-existent" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err4, ToolError::ExecutionFailed(_)));

        // Register a project
        tool.call(
            json!({
                "operation": "register",
                "cwd": "/workspace/repo-a",
                "description": "Repo A"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        // Register duplicate cwd should fail
        let err5 = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": "/workspace/repo-a",
                    "description": "Duplicate Repo A"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err5, ToolError::ExecutionFailed(_)));

        // Update with missing project_id
        let err6 = tool
            .call(
                json!({ "operation": "update", "description": "New Desc" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err6, ToolError::ExecutionFailed(_)));

        // Update with missing description
        let err7 = tool
            .call(
                json!({ "operation": "update", "project_id": "dummy-id" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err7, ToolError::ExecutionFailed(_)));

        // Update with non-existent project_id
        let err8 = tool
            .call(
                json!({
                    "operation": "update",
                    "project_id": "nonexistent",
                    "description": "Desc"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(matches!(err8, ToolError::ExecutionFailed(_)));
    }

    #[tokio::test]
    async fn test_project_tool_case_insensitivity_and_aliases() {
        let temp = tempdir().unwrap();
        let (tool, _) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;

        // is_read_only case-insensitivity
        assert!(tool.is_read_only(&json!({ "operation": "LIST" })));
        assert!(tool.is_read_only(&json!({ "operation": "Get" })));

        // Register with 'path' and 'desc' parameter aliases
        let reg_res = tool
            .call(
                json!({
                    "operation": "REGISTER",
                    "path": "/workspace/apps/analytics",
                    "desc": "Analytics Microservice"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(reg_res.data["registered"], true);
        let id = reg_res.data["project"]["id"].as_str().unwrap();

        // Get with 'name' alias and uppercase 'GET' operation
        let get_res = tool
            .call(
                json!({
                    "operation": "GET",
                    "name": "analytics"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(get_res.data["found"], true);
        assert_eq!(get_res.data["project"]["id"], id);

        // Update with 'id' alias
        let update_res = tool
            .call(
                json!({
                    "operation": "UPDATE",
                    "id": id,
                    "desc": "Updated Analytics Pipeline"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(update_res.data["updated"], true);

        // List with 'List' operation
        let list_res = tool
            .call(json!({ "operation": "List" }), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list_res.data["count"], 1);
    }

    /// Regression (#1435): a failed registry write must surface as a tool
    /// error on every mutation, never as `registered/updated/removed: true`.
    #[tokio::test]
    async fn mutations_fail_when_registry_write_fails() {
        let temp = tempdir().unwrap();
        let dir = temp.path();
        let (tool, reg) = create_test_tool(dir);
        let ctx = make_ctx(dir);
        let progress = NoopProgress;

        let registered = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": "/workspace/a",
                    "description": "A"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        let id = registered.data["project"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // A directory at the rename destination makes writes fail even as root.
        let file = dir.join("projects.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();

        for input in [
            json!({ "operation": "register", "cwd": "/workspace/b", "description": "B" }),
            json!({ "operation": "update", "project_id": id, "description": "Changed" }),
            json!({ "operation": "remove", "project_id": id }),
        ] {
            let err = tool.call(input.clone(), &ctx, &progress).await.unwrap_err();
            let ToolError::ExecutionFailed(message) = err else {
                panic!("expected ExecutionFailed for {input}, got {err:?}");
            };
            assert!(
                message.contains("persist registry"),
                "persistence error must reach the tool: {message}"
            );
        }

        assert_eq!(reg.list().await.len(), 1, "in-memory state did not change");
        let orphans: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(".tmp."))
            })
            .collect();
        assert!(
            orphans.is_empty(),
            "no orphaned uuid tmp files: {orphans:?}"
        );
    }
}
