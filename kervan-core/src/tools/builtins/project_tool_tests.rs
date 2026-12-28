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
        let backend = temp.path().join("apps/backend-api");
        let frontend = temp.path().join("apps/web-client");
        std::fs::create_dir_all(&backend).unwrap();
        std::fs::create_dir_all(&frontend).unwrap();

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
                    "cwd": backend.to_string_lossy(),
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
                    "cwd": frontend.to_string_lossy(),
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
        let repo_a = temp.path().join("repo-a");
        std::fs::create_dir_all(&repo_a).unwrap();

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
                "cwd": repo_a.to_string_lossy(),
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
                    "cwd": repo_a.to_string_lossy(),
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
        let analytics = temp.path().join("apps/analytics");
        std::fs::create_dir_all(&analytics).unwrap();

        // is_read_only case-insensitivity
        assert!(tool.is_read_only(&json!({ "operation": "LIST" })));
        assert!(tool.is_read_only(&json!({ "operation": "Get" })));

        // Register with 'path' and 'desc' parameter aliases
        let reg_res = tool
            .call(
                json!({
                    "operation": "REGISTER",
                    "path": analytics.to_string_lossy(),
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
        reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));
        let ctx = make_ctx(dir);
        let progress = NoopProgress;
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();

        let registered = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": a.to_string_lossy(),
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
            json!({ "operation": "register", "cwd": b.to_string_lossy(), "description": "B" }),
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

    fn error_message(err: ToolError) -> String {
        match err {
            ToolError::ExecutionFailed(message) => message,
            other => panic!("expected ExecutionFailed, got {other:?}"),
        }
    }

    /// Regression (#1436): spelling variants of one directory must collapse to
    /// a single canonical entry instead of registering the same workspace many
    /// times under different textual forms.
    #[tokio::test]
    async fn register_dedupes_spelling_variants() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let real = temp.path().join("real");
        let sibling = temp.path().join("sibling");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let canonical = std::fs::canonicalize(&real).unwrap();
        let canonical_str = canonical.to_string_lossy().into_owned();

        let first = tool
            .call(
                json!({
                    "operation": "register",
                    "cwd": format!("{}/", real.display()),
                    "description": "Real"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(first.data["project"]["cwd"], canonical_str);
        let id = first.data["project"]["id"].as_str().unwrap();

        let mut variants = vec![
            real.to_string_lossy().into_owned(),
            format!("{}/./", real.display()),
            format!("{}/../real", sibling.display()),
            format!("{}/./", canonical.display()),
        ];
        #[cfg(unix)]
        {
            let link = temp.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            variants.push(link.to_string_lossy().into_owned());
            variants.push(format!("{}/", link.display()));
        }

        for variant in variants {
            let err = tool
                .call(
                    json!({ "operation": "register", "cwd": variant, "description": "Dup" }),
                    &ctx,
                    &progress,
                )
                .await
                .unwrap_err();
            let message = error_message(err);
            assert!(message.contains("Project already exists"), "{message}");
            assert!(
                message.contains(id),
                "error must point to the existing id: {message}"
            );
        }

        let listed = reg.list().await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].cwd, canonical_str);
    }

    /// Regression (#1436): a symlinked spelling as the *first* registration
    /// still stores the canonical target, so later spellings dedupe too.
    #[cfg(unix)]
    #[tokio::test]
    async fn register_stores_canonical_target_of_symlink() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let canonical_str = std::fs::canonicalize(&real)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let first = tool
            .call(
                json!({ "operation": "register", "cwd": link.to_string_lossy() }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(first.data["project"]["cwd"], canonical_str);

        let err = tool
            .call(
                json!({ "operation": "register", "cwd": real.to_string_lossy() }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(error_message(err).contains("Project already exists"));
        assert_eq!(reg.list().await.len(), 1);
    }

    /// Regression (#1436): nonexistent, file, and literal `~` paths fail with
    /// clear errors and leave the registry untouched.
    #[tokio::test]
    async fn register_rejects_fake_paths() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let file = temp.path().join("not-a-dir.txt");
        std::fs::write(&file, "content").unwrap();
        let _home = crate::brand_home::test_env::HomeEnv::new(Some(temp.path()), None);

        for (path, expected) in [
            (
                temp.path()
                    .join("does-not-exist")
                    .to_string_lossy()
                    .into_owned(),
                "directory does not exist",
            ),
            ("relative/nope".to_string(), "directory does not exist"),
            (file.to_string_lossy().into_owned(), "is not a directory"),
            ("~/still-literal".to_string(), "directory does not exist"),
        ] {
            let err = tool
                .call(
                    json!({ "operation": "register", "cwd": path, "description": "Fake" }),
                    &ctx,
                    &progress,
                )
                .await
                .unwrap_err();
            let message = error_message(err);
            assert!(
                message.contains(expected),
                "expected '{expected}' for '{path}', got '{message}'"
            );
        }
        assert!(reg.list().await.is_empty());
    }

    /// Regression (#1436): `~` and relative spellings resolve to canonical
    /// absolute paths, matching `projectsNew`.
    #[tokio::test]
    async fn register_expands_tilde_and_relative_paths() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let home = temp.path().join("home");
        let session = temp.path().join("session");
        let home_proj = home.join("home-proj");
        let rel_proj = session.join("apps/rel-proj");
        std::fs::create_dir_all(&home_proj).unwrap();
        std::fs::create_dir_all(&rel_proj).unwrap();
        let ctx = make_ctx(&session);
        let progress = NoopProgress;
        let _home = crate::brand_home::test_env::HomeEnv::new(Some(&home), None);

        let tilde = tool
            .call(
                json!({ "operation": "register", "cwd": "~/home-proj" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(
            tilde.data["project"]["cwd"],
            std::fs::canonicalize(&home_proj)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(tilde.data["project"]["description"], "home-proj");

        let relative = tool
            .call(
                json!({ "operation": "register", "cwd": "apps/rel-proj/" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(
            relative.data["project"]["cwd"],
            std::fs::canonicalize(&rel_proj)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(reg.list().await.len(), 2);

        let dup = tool
            .call(
                json!({ "operation": "register", "cwd": "apps/../apps/./rel-proj" }),
                &ctx,
                &progress,
            )
            .await
            .unwrap_err();
        assert!(error_message(dup).contains("Project already exists"));
    }

    /// Regression (#1436): the 8-hex-char id namespace must not collide even
    /// when many workspaces are registered in one registry.
    #[tokio::test]
    async fn register_allocates_unique_short_ids() {
        let temp = tempdir().unwrap();
        let (tool, reg) = create_test_tool(temp.path());
        let ctx = make_ctx(temp.path());
        let progress = NoopProgress;
        let mut ids = std::collections::HashSet::new();

        for i in 0..40 {
            let dir = temp.path().join(format!("p-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            let res = tool
                .call(
                    json!({ "operation": "register", "cwd": dir.to_string_lossy() }),
                    &ctx,
                    &progress,
                )
                .await
                .unwrap();
            let id = res.data["project"]["id"].as_str().unwrap().to_string();
            assert_eq!(id.len(), 8);
            assert!(ids.insert(id), "duplicate project id allocated");
        }
        assert_eq!(reg.list().await.len(), 40);
    }
}
