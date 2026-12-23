//! Unified Cognitive & Deliverable Search Tool Integration Tests (Plan 22).
//!
//! Verifies:
//! 1. Co-retrieval of ADR decisions and catalog deliverables under scope "all".
//! 2. Faceted scope filtering ("decision", "incident", "deliverable", "memory").
//! 3. Recall boost applied to local memory matches via `record_recall`.
//! 4. Cross-project fleet discovery across multi-project registries without mutating foreign memory.
//! 5. Empty query and zero-hit handling.

use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::CatalogStore;
use kervan_core::engine::memory::{MemoryCategory, MemoryStore};
use kervan_core::engine::projects::ProjectRegistry;
use kervan_core::tools::builtins::UnifiedSearchTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};
use serde_json::json;

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

fn make_test_context(cwd: PathBuf) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd,
        model: "test-model".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

fn make_deliverable_entry(urn: &str, name: &str, rel_path: &str, description: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: PathBuf::from(rel_path),
        content_hash: "hash_test_sig".to_string(),
        size_bytes: 512,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({
            "description": description,
            "dependencies": [],
            "is_dirty": false,
        }),
    }
}

#[tokio::test]
async fn test_co_retrieval_memory_and_catalog() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    // Seed ADR decision in memory
    mem_store
        .add_with_importance(
            "ADR: Use Redis token revocation list for distributed session auth".into(),
            MemoryCategory::Decision,
            "agent:decision_extractor".into(),
            0.9,
        )
        .await
        .unwrap();

    // Seed Deliverable in catalog
    let cat_file = tmp.path().join("catalog.jsonl");
    let cat_store = Arc::new(CatalogStore::open(&cat_file).await.unwrap());
    let deliverable = make_deliverable_entry(
        "urn:kervan:artifact:core:session_token_manager.rs",
        "session_token_manager.rs",
        "src/auth/session_token_manager.rs",
        "Core token validation and Redis token revocation engine",
    );
    cat_store.insert(deliverable).await.unwrap();

    let tool = UnifiedSearchTool::new(mem_store.clone(), Some(cat_store), None);
    let ctx = make_test_context(tmp.path().to_path_buf());

    let res = tool
        .call(
            json!({ "query": "token revocation", "scope": "all", "limit": 5 }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let results = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(
        results.len(),
        2,
        "Expected both decision and deliverable hits"
    );

    let kinds: Vec<&str> = results
        .iter()
        .map(|h| h.get("kind").unwrap().as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"decision"));
    assert!(kinds.contains(&"deliverable"));

    let badges: Vec<&str> = results
        .iter()
        .map(|h| h.get("badge").unwrap().as_str().unwrap())
        .collect();
    assert!(badges.contains(&"[DECISION]"));
    assert!(badges.contains(&"[DELIVERABLE]"));

    let summary = res.data.get("summary").unwrap().as_str().unwrap();
    assert!(summary.contains("[DECISION]"));
    assert!(summary.contains("[DELIVERABLE]"));
}

#[tokio::test]
async fn test_faceted_scope_filtering() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    // Decision
    mem_store
        .add_with_importance(
            "ADR: Switch database connection pool to deadpool-postgres".into(),
            MemoryCategory::Decision,
            "agent:arch".into(),
            0.95,
        )
        .await
        .unwrap();

    // Incident
    mem_store
        .add_with_importance(
            "Episodic incident: database connection timeout during high concurrency".into(),
            MemoryCategory::Fact,
            "incident:db_timeout".into(),
            0.85,
        )
        .await
        .unwrap();

    // General Fact
    mem_store
        .add_with_importance(
            "Database replica endpoint is pg-replica.internal:5432".into(),
            MemoryCategory::Fact,
            "agent:docs".into(),
            0.7,
        )
        .await
        .unwrap();

    // Deliverable
    let cat_file = tmp.path().join("catalog.jsonl");
    let cat_store = Arc::new(CatalogStore::open(&cat_file).await.unwrap());
    cat_store
        .insert(make_deliverable_entry(
            "urn:kervan:artifact:core:db_pool.rs",
            "db_pool.rs",
            "src/db/pool.rs",
            "Database connection pool configuration and metrics",
        ))
        .await
        .unwrap();

    let tool = UnifiedSearchTool::new(mem_store.clone(), Some(cat_store), None);
    let ctx = make_test_context(tmp.path().to_path_buf());

    // 1. Scope: decision
    let res = tool
        .call(
            json!({ "query": "database", "scope": "decision" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let hits = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].get("kind").unwrap(), "decision");

    // 2. Scope: incident
    let res = tool
        .call(
            json!({ "query": "database", "scope": "incident" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let hits = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].get("kind").unwrap(), "incident");

    // 3. Scope: deliverable
    let res = tool
        .call(
            json!({ "query": "database", "scope": "deliverable" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let hits = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].get("kind").unwrap(), "deliverable");

    // 4. Scope: memory
    let res = tool
        .call(
            json!({ "query": "database", "scope": "memory" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    let hits = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(
        hits.len(),
        3,
        "Memory scope must return all matching memory entries"
    );
    for hit in hits {
        assert_ne!(hit.get("kind").unwrap(), "deliverable");
    }
}

#[tokio::test]
async fn test_local_recall_boost() {
    let tmp = tempdir().unwrap();
    let mem_file = tmp.path().join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let outcome = mem_store
        .add_with_importance(
            "Recall target: cryptography curve25519 key exchange parameters".into(),
            MemoryCategory::Fact,
            "agent:crypto".into(),
            0.8,
        )
        .await
        .unwrap();

    let target_id = outcome.entry.id;

    let tool = UnifiedSearchTool::new(mem_store.clone(), None, None);
    let ctx = make_test_context(tmp.path().to_path_buf());

    let res = tool
        .call(
            json!({ "query": "curve25519", "scope": "all" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    assert_eq!(res.data.get("count").unwrap(), 1);

    // Verify recall count was boosted
    let entries = mem_store.list().await;
    let boosted = entries.iter().find(|e| e.id == target_id).unwrap();
    assert_eq!(
        boosted.recall_count, 1,
        "Expected recall count incremented on search hit"
    );
    assert!(boosted.last_recalled_at.is_some());
}

/// The recall boost is a store write, so headless engines must not treat
/// UnifiedSearch as a read-only lookup (#1222 review).
#[test]
fn test_unified_search_declares_mutating_contract() {
    let tmp = tempdir().unwrap();
    let mem_store = Arc::new(MemoryStore::load_with_path(tmp.path().join("memory.jsonl")));
    let tool = UnifiedSearchTool::new(mem_store, None, None);
    let input = json!({ "query": "curve25519", "scope": "all" });
    assert!(!tool.is_read_only(&input));
    assert!(!tool.is_concurrency_safe(&input));
}

#[tokio::test]
async fn test_cross_project_fleet_discovery_read_only() {
    let tmp = tempdir().unwrap();
    let proj_a_dir = tmp.path().join("project_a");
    let proj_b_dir = tmp.path().join("project_b");
    tokio::fs::create_dir_all(proj_a_dir.join(".kervan"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(proj_b_dir.join(".kervan"))
        .await
        .unwrap();

    let cat_a = Arc::new(
        CatalogStore::open(&proj_a_dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );
    let cat_b = Arc::new(
        CatalogStore::open(&proj_b_dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    // Project B has a foreign deliverable and foreign memory
    let b_deliverable = make_deliverable_entry(
        "urn:kervan:artifact:project_b:federated_rpc.rs",
        "federated_rpc.rs",
        "src/rpc/federated.rs",
        "Fleet-wide federated RPC transmission layer",
    );
    cat_b.insert(b_deliverable).await.unwrap();

    let mem_b_file = proj_b_dir.join(".kervan").join("memory.jsonl");
    let mem_b = Arc::new(MemoryStore::load_with_path(mem_b_file));
    let outcome_b = mem_b
        .add_with_importance(
            "Foreign decision: project_b uses Protocol Buffers for federated serialization".into(),
            MemoryCategory::Decision,
            "agent:b".into(),
            0.9,
        )
        .await
        .unwrap();

    let target_b_id = outcome_b.entry.id;

    let reg_file = tmp.path().join("projects.json");
    let registry = Arc::new(ProjectRegistry::new_with_path(reg_file));
    registry
        .register(proj_a_dir.to_string_lossy().to_string(), "Project A".into())
        .await
        .unwrap();
    registry
        .register(proj_b_dir.to_string_lossy().to_string(), "Project B".into())
        .await
        .unwrap();

    let fed = Arc::new(
        FederatedCatalog::new(registry.clone())
            .with_local_store("project_a".to_string(), (*cat_a).clone()),
    );
    cat_a.set_federation(fed).await;

    let mem_a = Arc::new(MemoryStore::load_with_path(
        proj_a_dir.join(".kervan").join("memory.jsonl"),
    ));
    let tool = UnifiedSearchTool::new(mem_a, Some(cat_a), Some(registry));
    let ctx = make_test_context(proj_a_dir.clone());

    let res = tool
        .call(
            json!({ "query": "federated", "scope": "all", "cross_project": true }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let hits = res.data.get("results").unwrap().as_array().unwrap();
    assert!(
        hits.len() >= 2,
        "Expected hits from project_b memory and catalog"
    );

    // Verify foreign memory recall count was NOT mutated
    let b_entries = mem_b.list().await;
    let b_entry = b_entries.iter().find(|e| e.id == target_b_id).unwrap();
    assert_eq!(
        b_entry.recall_count, 0,
        "Foreign memory recall count must remain intact (read-only)"
    );
}

#[tokio::test]
async fn test_empty_query_and_zero_matches() {
    let tmp = tempdir().unwrap();
    let mem_store = Arc::new(MemoryStore::load_with_path(tmp.path().join("memory.jsonl")));
    let tool = UnifiedSearchTool::new(mem_store, None, None);
    let ctx = make_test_context(tmp.path().to_path_buf());

    // Empty query
    let res = tool
        .call(json!({ "query": "   " }), &ctx, &NoopProgress)
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(res.data.get("count").unwrap(), 0);
    assert_eq!(
        res.data.get("results").unwrap().as_array().unwrap().len(),
        0
    );

    // No match
    let res = tool
        .call(
            json!({ "query": "nonexistent_term_xyz_123" }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(res.data.get("count").unwrap(), 0);
    assert_eq!(
        res.data.get("results").unwrap().as_array().unwrap().len(),
        0
    );
}

/// Regression: a workspace marked LocalOnly (via its config override) must
/// not leak its memory into cross-project unified search.
#[tokio::test]
async fn test_local_only_workspace_memory_excluded_from_cross_project_search() {
    let tmp = tempdir().unwrap();
    let proj_a = tmp.path().join("project_a");
    let proj_b = tmp.path().join("project_b");
    tokio::fs::create_dir_all(proj_a.join(".kervan"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(proj_b.join(".kervan"))
        .await
        .unwrap();

    std::fs::write(
        proj_b.join(".kervan").join("config.json"),
        json!({"catalog": {"fleet_visibility": "local-only"}}).to_string(),
    )
    .unwrap();

    let cat_a = Arc::new(
        CatalogStore::open(&proj_a.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    let mem_b = MemoryStore::load_with_path(proj_b.join(".kervan").join("memory.jsonl"));
    mem_b
        .add_with_importance(
            "SECRETLOCALONLY: project_b private architectural decision".into(),
            MemoryCategory::Decision,
            "agent:b".into(),
            0.9,
        )
        .await
        .unwrap();

    let registry = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    registry
        .register(proj_a.to_string_lossy().to_string(), "Project A".into())
        .await
        .unwrap();
    registry
        .register(proj_b.to_string_lossy().to_string(), "Project B".into())
        .await
        .unwrap();

    let mem_a = Arc::new(MemoryStore::load_with_path(
        proj_a.join(".kervan").join("memory.jsonl"),
    ));
    let tool = UnifiedSearchTool::new(mem_a, Some(cat_a), Some(registry));
    let ctx = make_test_context(proj_a.clone());

    let res = tool
        .call(
            json!({ "query": "SECRETLOCALONLY", "scope": "all", "cross_project": true }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let results = res.data.get("results").unwrap().as_array().unwrap();
    assert!(
        results.is_empty(),
        "LocalOnly workspace memory must be excluded from cross-project search"
    );
}

/// Regression: cross-project deliverable search via the hybrid engine must
/// exclude every hit from a LocalOnly workspace even when multiple hits share
/// the same project slug, while keeping hits from visible workspaces.
#[tokio::test]
async fn test_cross_project_hybrid_search_caches_and_filters_local_only_deliverables() {
    use kervan_core::config::CatalogSearchConfig;
    use kervan_core::engine::catalog::search::CatalogSearchEngine;

    let tmp = tempdir().unwrap();
    let proj_a = tmp.path().join("project_a");
    let proj_b = tmp.path().join("project_b");
    let proj_c = tmp.path().join("project_c");
    for dir in [&proj_a, &proj_b, &proj_c] {
        tokio::fs::create_dir_all(dir.join(".kervan"))
            .await
            .unwrap();
    }
    std::fs::write(
        proj_b.join(".kervan").join("config.json"),
        json!({"catalog": {"fleet_visibility": "local-only"}}).to_string(),
    )
    .unwrap();

    let cat_a = Arc::new(
        CatalogStore::open(&proj_a.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );
    let engine = Arc::new(CatalogSearchEngine::new(&CatalogSearchConfig {
        enabled: true,
        provider: None,
        max_doc_bytes: 65_536,
    }));

    for i in 0..3 {
        let entry = make_deliverable_entry(
            &format!("urn:kervan:artifact:project_b:secret_{i}.rs"),
            &format!("secret_{i}.rs"),
            &format!("src/secret_{i}.rs"),
            "cachedfiltertoken private deliverable",
        );
        engine.index_entry("project_b", &proj_b, &entry, true).await;
    }
    for i in 0..2 {
        let entry = make_deliverable_entry(
            &format!("urn:kervan:artifact:project_c:public_{i}.rs"),
            &format!("public_{i}.rs"),
            &format!("src/public_{i}.rs"),
            "cachedfiltertoken public deliverable",
        );
        engine.index_entry("project_c", &proj_c, &entry, true).await;
    }
    cat_a.set_search_engine(engine).await;

    let registry = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    for (dir, label) in [
        (&proj_a, "Project A"),
        (&proj_b, "Project B"),
        (&proj_c, "Project C"),
    ] {
        registry
            .register(dir.to_string_lossy().to_string(), label.into())
            .await
            .unwrap();
    }

    let mem_a = Arc::new(MemoryStore::load_with_path(
        proj_a.join(".kervan").join("memory.jsonl"),
    ));
    let tool = UnifiedSearchTool::new(mem_a, Some(cat_a), Some(registry));
    let ctx = make_test_context(proj_a);

    let res = tool
        .call(
            json!({
                "query": "cachedfiltertoken",
                "scope": "deliverable",
                "cross_project": true,
                "limit": 10
            }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let results = res.data.get("results").unwrap().as_array().unwrap();
    assert_eq!(
        results.len(),
        2,
        "Only the two project_c hits should survive"
    );
    assert!(results.iter().all(|h| h["project"] == "project_c"));
}
