#[cfg(test)]
mod tests {
    use super::super::memory_tool::*;
    use crate::engine::memory::{MemoryStore, MemoryStoreRegistry};
    use crate::tools::trait_def::*;
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::tempdir;

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
    }

    /// A tool pointed at a tempdir-backed store: nothing here may touch the
    /// user's real `~/.kervan/memory.jsonl`.
    fn make_tool(dir: &std::path::Path) -> (Arc<MemoryStore>, MemoryTool) {
        let store = Arc::new(MemoryStore::load_with_path(dir.join("memory.jsonl")));
        let tool = MemoryTool::new(Arc::clone(&store));
        (store, tool)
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
    async fn test_memory_tool_schema_and_name() {
        let dir = tempdir().unwrap();
        let (_store, tool) = make_tool(dir.path());
        assert_eq!(tool.name(), "MemoryTool");
        assert!(tool.aliases().contains(&"Memory"));
        assert!(!tool.prompt().is_empty());
        let schema = tool.input_schema();
        assert_eq!(schema.schema_type, "object");
        let props = schema.properties.unwrap();
        assert!(props.get("importance").is_some());
    }

    #[tokio::test]
    async fn test_memory_tool_call_valid() {
        let dir = tempdir().unwrap();
        let memory_file = dir.path().join("memory.jsonl");
        let (_store, tool) = make_tool(dir.path());
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let input = json!({
            "content": "User prefers dark mode",
            "category": "preference"
        });

        let res = tool.call(input, &ctx, &progress).await;
        assert!(res.is_ok());
        let result = res.unwrap();
        assert!(!result.is_error);
        assert_eq!(result.data["category"], "preference");

        // The entry landed in the redirected file via the store, not in the
        // user's real ~/.kervan/memory.jsonl.
        let written = std::fs::read_to_string(&memory_file).unwrap();
        assert!(written.contains("User prefers dark mode"));
        // Store-routed writes carry the full schema (importance present).
        assert!(written.contains("importance"));
    }

    #[tokio::test]
    async fn test_memory_tool_call_missing_fields() {
        let dir = tempdir().unwrap();
        let (_store, tool) = make_tool(dir.path());
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let res = tool.call(json!({}), &ctx, &progress).await;
        assert!(res.is_err());
        assert!(!dir.path().join("memory.jsonl").exists());
    }

    #[tokio::test]
    async fn test_memory_tool_rejects_credential_content() {
        let dir = tempdir().unwrap();
        let (_store, tool) = make_tool(dir.path());
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let res = tool
            .call(
                json!({
                    "content": "The API key is sk-test0123456789abcdefghij for the deploy account",
                    "category": "fact"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(res.is_error);
        assert_eq!(res.data["saved"], false);
        // Nothing was persisted.
        assert!(!dir.path().join("memory.jsonl").exists());
    }

    #[tokio::test]
    async fn test_memory_tool_duplicate_save_is_idempotent() {
        let dir = tempdir().unwrap();
        let (_store, tool) = make_tool(dir.path());
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;
        let input = json!({ "content": "User prefers dark mode", "category": "preference" });

        tool.call(input.clone(), &ctx, &progress).await.unwrap();
        let second = tool.call(input, &ctx, &progress).await.unwrap();
        assert!(!second.is_error);
        assert_eq!(second.data["duplicate"], true);

        let written = std::fs::read_to_string(dir.path().join("memory.jsonl")).unwrap();
        assert_eq!(written.lines().count(), 1);
    }

    #[tokio::test]
    async fn test_memory_tool_with_registry_saves_to_the_session_project() {
        let dir = tempdir().unwrap();
        let global = Arc::new(MemoryStore::load_with_path(dir.path().join("global.jsonl")));
        let registry = Arc::new(MemoryStoreRegistry::new(Arc::clone(&global)));
        let tool = MemoryTool::new(Arc::clone(&global)).with_store_registry(registry);

        // A session whose cwd has its own `.kervan/` gets a project store.
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".kervan")).unwrap();
        let ctx = make_ctx(&project);

        tool.call(
            json!({ "content": "Project uses tokio", "category": "fact" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();

        let project_file = project.join(".kervan").join("memory.jsonl");
        let written = std::fs::read_to_string(&project_file).unwrap();
        assert!(written.contains("Project uses tokio"));
        // The daemon-wide store is untouched: the old bug wrote it here while
        // the engine read the project store.
        assert!(!dir.path().join("global.jsonl").exists());
    }

    #[tokio::test]
    async fn test_memory_tool_topic_key_is_stored_and_supersedes_under_assist() {
        let dir = tempdir().unwrap();
        let (store, tool) = make_tool(dir.path());
        store.set_decay_config(crate::engine::memory::DecayConfig {
            temporal_enabled: true,
            write_policy: crate::engine::memory::MemoryWritePolicy::Assist,
            ..crate::engine::memory::DecayConfig::default()
        });
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        let schema = tool.input_schema();
        let props = schema.properties.unwrap();
        assert!(props.get("topic_key").is_some(), "schema carries topic_key");

        let first = tool
            .call(
                json!({
                    "content": "Model provider is alpha",
                    "category": "fact",
                    "topic_key": "user:model-provider"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!first.is_error);
        assert_eq!(first.data["topic_key"], "user:model-provider");
        assert_eq!(first.data["supersedes"], serde_json::Value::Null);
        let first_id = first.data["id"].as_str().unwrap().to_string();

        let second = tool
            .call(
                json!({
                    "content": "Model provider is beta",
                    "category": "fact",
                    "topic_key": "user:model-provider"
                }),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!second.is_error);
        assert_eq!(
            second.data["supersedes"], first_id,
            "assist supersede names the previous entry"
        );
        let listed = store.list().await;
        assert_eq!(listed.len(), 1, "only the successor is active");
        assert!(listed[0].content.contains("beta"));
    }

    #[tokio::test]
    async fn test_memory_tool_importance_reaches_store() {
        let dir = tempdir().unwrap();
        let (store, tool) = make_tool(dir.path());
        let ctx = make_ctx(dir.path());
        let progress = NoopProgress;

        tool.call(
            json!({ "content": "Production DB is postgres", "category": "fact", "importance": 0.9 }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
        let list = store.list().await;
        assert_eq!(list.len(), 1);
        assert!((list[0].importance - 0.9).abs() < f64::EPSILON);
    }
}
