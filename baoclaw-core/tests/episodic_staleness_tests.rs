use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use baoclaw_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use baoclaw_core::engine::catalog::store::CatalogStore;
use baoclaw_core::engine::memory::{MemoryCategory, MemoryStore};
use baoclaw_core::engine::team::executor::TeamExecutor;
use baoclaw_core::engine::team::SubAgent;
use baoclaw_core::tools::builtins::MemorySearchTool;
use baoclaw_core::tools::trait_def::{ProgressSender, Tool, ToolContext};

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

fn make_tool_ctx(cwd: &std::path::Path) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: cwd.to_path_buf(),
        model: "test-model".into(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 128_000,
        auto_compact_threshold_ratio: 0.8,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

fn create_test_entry(urn: &str, path: &str, deps: &[&str], is_dirty: bool) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: urn.to_string(),
        relative_path: PathBuf::from(path),
        content_hash: "hash_test_123".to_string(),
        size_bytes: 1024,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({
            "dependencies": deps,
            "is_dirty": is_dirty,
        }),
    }
}

#[tokio::test]
async fn test_upstream_invalidation_generates_episodic_incident() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let catalog = Arc::new(CatalogStore::new_in_memory().with_memory_store(mem_store.clone()));

    let upstream_urn = "urn:baoclaw:artifact:shared-sdk:types.d.ts";
    let downstream_urn = "urn:baoclaw:artifact:web-client:api.ts";

    // 1. Register upstream and downstream deliverables
    catalog
        .insert(create_test_entry(
            upstream_urn,
            "packages/shared/types.d.ts",
            &[],
            false,
        ))
        .await
        .unwrap();

    catalog
        .insert(create_test_entry(
            downstream_urn,
            "apps/web/api.ts",
            &[upstream_urn],
            false,
        ))
        .await
        .unwrap();

    // 2. Invalidate upstream deliverable
    let invalidated = catalog.invalidate_recursive(upstream_urn).await;
    assert!(invalidated.contains(&downstream_urn.to_string()));

    // 3. Verify episodic incident was generated and stored in MemoryStore
    let memories = mem_store.list().await;
    assert_eq!(memories.len(), 1, "Expected 1 episodic incident recorded");

    let entry = &memories[0];
    assert_eq!(entry.category, MemoryCategory::Fact);
    assert!((entry.importance - 0.85).abs() < f64::EPSILON);
    assert!(entry.content.contains("[STALENESS-CASE]"));
    assert!(entry.content.contains("shared-sdk:types.d.ts"));
    assert!(entry.content.contains("web-client:api.ts"));
    assert!(entry.source.starts_with("incident:"));
}

#[tokio::test]
async fn test_flap_filter_dampens_repeated_invalidations() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let catalog = Arc::new(CatalogStore::new_in_memory().with_memory_store(mem_store.clone()));

    let upstream_urn = "urn:baoclaw:artifact:shared-sdk:types.d.ts";
    let downstream_urn = "urn:baoclaw:artifact:web-client:api.ts";

    catalog
        .insert(create_test_entry(
            upstream_urn,
            "packages/shared/types.d.ts",
            &[],
            false,
        ))
        .await
        .unwrap();

    catalog
        .insert(create_test_entry(
            downstream_urn,
            "apps/web/api.ts",
            &[upstream_urn],
            false,
        ))
        .await
        .unwrap();

    // Fire 10 rapid invalidations
    for _ in 0..10 {
        catalog.invalidate_recursive(upstream_urn).await;
    }

    // Cooldown dampening ensures only 1 entry is recorded
    let memories = mem_store.list().await;
    assert_eq!(
        memories.len(),
        1,
        "Flap dampening should collapse 10 rapid invalidations to 1 incident"
    );
}

#[tokio::test]
async fn test_agent_failure_against_stale_dependencies_records_incident() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let catalog = Arc::new(CatalogStore::new_in_memory().with_memory_store(mem_store.clone()));

    let stale_urn = "urn:baoclaw:artifact:shared-sdk:types.d.ts";
    catalog
        .insert(create_test_entry(
            stale_urn,
            "packages/shared/types.d.ts",
            &[],
            true,
        ))
        .await
        .unwrap();

    let agent = SubAgent::new("worker-web-build", "Build Web Client");
    let error_message = "error TS2345: Argument of type 'string' is not assignable to 'number'";

    TeamExecutor::maybe_record_agent_failure_incident(
        &agent,
        error_message,
        &Some(catalog.clone()),
        &Some(mem_store.clone()),
    )
    .await;

    let memories = mem_store.list().await;
    assert_eq!(
        memories.len(),
        1,
        "Expected task failure incident to be recorded"
    );

    let incident = &memories[0];
    assert!(incident.content.contains("[INCIDENT]"));
    assert!(incident.content.contains("worker-web-build"));
    assert!(incident.content.contains("TS2345"));
    assert!(incident.content.contains("Mitigation:"));
}

#[tokio::test]
async fn test_search_tool_recalls_episodic_incident() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let catalog = Arc::new(CatalogStore::new_in_memory().with_memory_store(mem_store.clone()));

    let upstream_urn = "urn:baoclaw:artifact:shared-sdk:types.d.ts";
    let downstream_urn = "urn:baoclaw:artifact:web-client:api.ts";

    catalog
        .insert(create_test_entry(
            upstream_urn,
            "packages/shared/types.d.ts",
            &[],
            false,
        ))
        .await
        .unwrap();

    catalog
        .insert(create_test_entry(
            downstream_urn,
            "apps/web/api.ts",
            &[upstream_urn],
            false,
        ))
        .await
        .unwrap();

    catalog.invalidate_recursive(upstream_urn).await;

    // Search for the incident using MemorySearchTool
    let search_tool = MemorySearchTool::new(mem_store.clone());
    let ctx = make_tool_ctx(tmp.path());
    let progress = NoopProgress;
    let result = search_tool
        .call(
            serde_json::json!({
                "query": "shared-sdk web-client"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    let output = serde_json::to_string(&result.data).unwrap();
    assert!(output.contains("[STALENESS-CASE]"));
    assert!(output.contains("shared-sdk:types.d.ts"));
    assert!(output.contains("web-client:api.ts"));
}
