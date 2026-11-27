#[cfg(test)]
mod tests {
    use super::super::evolve_tool::*;
    use crate::tools::trait_def::*;
    use serde_json::json;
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
            abort_signal: std::sync::Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 100000,
            auto_compact_threshold_ratio: 0.8,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    #[tokio::test]
    async fn test_evolve_tool_create_skill() {
        let dir = tempdir().unwrap();
        let engine =
            crate::engine::evolution::EvolutionEngine::with_base_dir(dir.path().to_path_buf());
        let tool = EvolveTool::new(std::sync::Arc::new(engine));
        assert_eq!(tool.name(), "Evolve");

        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let input = json!({
            "operation": "create_skill",
            "skill_name": "test_skill",
            "content": "# Test Skill\nDo X then Y.",
            "scope": "project"
        });

        let res = tool.call(input, &ctx, &progress).await;
        assert!(res.is_ok());
        let result = res.unwrap();
        assert_eq!(result.data["created"], true);
    }

    #[tokio::test]
    async fn test_evolve_tool_rejects_traversal_skill_name() {
        let dir = tempdir().unwrap();
        let engine =
            crate::engine::evolution::EvolutionEngine::with_base_dir(dir.path().to_path_buf());
        let tool = EvolveTool::new(std::sync::Arc::new(engine));
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        for name in ["../../evil", "/tmp/pwned", "a/b", "a\\b", ".."] {
            let input = json!({
                "operation": "create_skill",
                "skill_name": name,
                "content": "# Evil",
                "scope": "project"
            });
            let res = tool.call(input, &ctx, &progress).await;
            assert!(res.is_err(), "expected rejection for skill_name {:?}", name);
        }

        // Nothing escaped the project skills dir
        assert!(!dir.path().join("evil.md").exists());
    }

    #[tokio::test]
    async fn test_evolve_tool_improve_skill_rejects_traversal_skill_name() {
        let dir = tempdir().unwrap();
        let engine =
            crate::engine::evolution::EvolutionEngine::with_base_dir(dir.path().to_path_buf());
        let tool = EvolveTool::new(std::sync::Arc::new(engine));
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let input = json!({
            "operation": "improve_skill",
            "skill_name": "../../evil",
            "content": "# Evil",
            "scope": "project"
        });
        let res = tool.call(input, &ctx, &progress).await;
        assert!(res.is_err());
        assert!(!dir.path().join("evil.md").exists());
    }

    #[tokio::test]
    async fn test_evolve_tool_is_read_only_and_concurrency_safe() {
        let dir = tempdir().unwrap();
        let engine =
            crate::engine::evolution::EvolutionEngine::with_base_dir(dir.path().to_path_buf());
        let tool = EvolveTool::new(std::sync::Arc::new(engine));

        assert!(tool.is_read_only(&json!({ "operation": "list_candidates" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "list_candidates" })));

        assert!(!tool.is_read_only(&json!({ "operation": "export_training" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "export_training" })));

        assert!(!tool.is_read_only(&json!({ "operation": "create_skill" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "create_skill" })));

        assert!(!tool.is_read_only(&json!({ "operation": "improve_skill" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "improve_skill" })));
    }

    // Regression (#634): `improve_skill` reads the current version through the
    // async `tokio::fs` path. If that read is dropped or never awaited, the
    // version restarts at 1 instead of incrementing the file's own version.
    #[tokio::test]
    async fn test_evolve_tool_improve_skill_bumps_existing_version() {
        let dir = tempdir().unwrap();
        let skills = dir.path().join(".kervan").join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        std::fs::write(
            skills.join("bump_me.md"),
            "---\ndescription: old\nversion: 3\n---\n\nold body\n",
        )
        .unwrap();

        let engine =
            crate::engine::evolution::EvolutionEngine::with_base_dir(dir.path().to_path_buf());
        let tool = EvolveTool::new(std::sync::Arc::new(engine));
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({
                    "operation": "improve_skill",
                    "skill_name": "bump_me",
                    "content": "# New body",
                    "scope": "project"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert_eq!(
            result.data["version"], 4,
            "existing version must be read and bumped"
        );
        let written = std::fs::read_to_string(skills.join("bump_me.md")).unwrap();
        assert!(written.contains("version: 4"), "written skill: {written}");
        assert!(written.contains("# New body"), "written skill: {written}");
    }

    #[test]
    fn evolve_tool_read_only_only_for_list_candidates() {
        let tmp = tempdir().unwrap();
        let engine =
            std::sync::Arc::new(crate::engine::evolution::EvolutionEngine::new(tmp.path()));
        let tool = EvolveTool::new(engine);

        let list = json!({ "operation": "list_candidates" });
        assert!(tool.is_read_only(&list));
        assert!(tool.is_concurrency_safe(&list));

        for op in [
            "export_training",
            "create_skill",
            "improve_skill",
            "promote",
            "run_improvement_cycle",
        ] {
            let input = json!({ "operation": op });
            assert!(
                !tool.is_read_only(&input),
                "operation '{op}' must not be read-only"
            );
            assert!(
                !tool.is_concurrency_safe(&input),
                "operation '{op}' must not be concurrency-safe"
            );
        }
    }

    #[tokio::test]
    async fn export_training_writes_atomically_without_leaving_temp_files() {
        let tmp = tempdir().unwrap();
        let engine =
            std::sync::Arc::new(crate::engine::evolution::EvolutionEngine::new(tmp.path()));
        let tool = EvolveTool::new(engine);
        let ctx = ToolContext {
            cwd: tmp.path().to_path_buf(),
            ..ToolContext::default()
        };

        let res = tool
            .call(
                json!({ "operation": "export_training" }),
                &ctx,
                &crate::engine::query_engine::NoopProgressSender,
            )
            .await
            .unwrap();
        assert!(!res.is_error);

        let evo_dir = tmp.path().join(".kervan").join("evolution");
        assert!(evo_dir.join("training_export.jsonl").exists());

        let leftovers: Vec<_> = std::fs::read_dir(&evo_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files must not remain after export"
        );
    }
}
