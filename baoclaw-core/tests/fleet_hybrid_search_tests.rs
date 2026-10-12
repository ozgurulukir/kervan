//! Fleet-Wide Hybrid Semantic Deliverable Search Integration Tests (Plan 21).
//!
//! Verifies:
//! 1. Exact identifier lookup matches #1 via BM25 (`jwt_auth`).
//! 2. Natural language intent query matches conceptual deliverable via vector similarity.
//! 3. Freshness status boost and accurate `🟢 Fresh` / `🔴 Stale` badges upon invalidation.
//! 4. Cross-project fleet discovery across multiple registered workspaces.
//! 5. Disabled configuration cleanly falls back to keyword substring matching.

use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use baoclaw_core::config::CatalogSearchConfig;
use baoclaw_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use baoclaw_core::engine::catalog::federation::FederatedCatalog;
use baoclaw_core::engine::catalog::search::CatalogSearchEngine;
use baoclaw_core::engine::catalog::CatalogStore;
use baoclaw_core::engine::projects::ProjectRegistry;
use baoclaw_core::tools::builtins::catalog_tool::CatalogTool;
use baoclaw_core::tools::trait_def::{ProgressSender, Tool, ToolContext};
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

/// Helper to set up two registered workspaces in a hermetic temporary directory.
async fn setup_fleet_workspaces(
    tmp: &tempfile::TempDir,
) -> (
    PathBuf,
    Arc<CatalogStore>,
    PathBuf,
    Arc<CatalogStore>,
    Arc<FederatedCatalog>,
) {
    let backend_dir = tmp.path().join("backend");
    let frontend_dir = tmp.path().join("frontend");
    tokio::fs::create_dir_all(backend_dir.join(".baoclaw"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(frontend_dir.join(".baoclaw"))
        .await
        .unwrap();

    let cat_backend_file = backend_dir.join(".baoclaw").join("catalog.jsonl");
    let cat_frontend_file = frontend_dir.join(".baoclaw").join("catalog.jsonl");

    let store_backend = Arc::new(CatalogStore::open(&cat_backend_file).await.unwrap());
    let store_frontend = Arc::new(CatalogStore::open(&cat_frontend_file).await.unwrap());

    let reg_file = tmp.path().join("projects.json");
    let registry = Arc::new(ProjectRegistry::new_with_path(reg_file));

    registry
        .register(
            backend_dir.to_string_lossy().to_string(),
            "Backend Service".to_string(),
        )
        .await
        .unwrap();
    registry
        .register(
            frontend_dir.to_string_lossy().to_string(),
            "Frontend App".to_string(),
        )
        .await
        .unwrap();

    let fed = Arc::new(
        FederatedCatalog::new(registry.clone())
            .with_local_store("backend".to_string(), (*store_backend).clone()),
    );

    store_backend.set_federation(fed.clone()).await;

    (
        backend_dir,
        store_backend,
        frontend_dir,
        store_frontend,
        fed,
    )
}

#[tokio::test]
async fn test_bm25_exact_identifier_precision() {
    let tmp = tempdir().unwrap();
    let ws_dir = tmp.path().join("auth");
    tokio::fs::create_dir_all(ws_dir.join(".baoclaw"))
        .await
        .unwrap();

    let store = Arc::new(
        CatalogStore::open(ws_dir.join(".baoclaw").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    let search_config = CatalogSearchConfig {
        enabled: true,
        provider: None,
        max_doc_bytes: 65_536,
    };
    let search_engine = Arc::new(CatalogSearchEngine::new(&search_config));
    store.set_search_engine(search_engine.clone()).await;

    // Register 3 items
    let entry1 = IndexEntry {
        urn: "urn:baoclaw:artifact:auth:jwt_auth.rs".to_string(),
        category: IndexCategory::Artifact,
        name: "jwt_auth".to_string(),
        relative_path: PathBuf::from("src/jwt_auth.rs"),
        content_hash: "hash1".to_string(),
        size_bytes: 120,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "Token signature verifier" }),
    };

    let entry2 = IndexEntry {
        urn: "urn:baoclaw:artifact:auth:password_hash.rs".to_string(),
        category: IndexCategory::Artifact,
        name: "password_hash".to_string(),
        relative_path: PathBuf::from("src/password_hash.rs"),
        content_hash: "hash2".to_string(),
        size_bytes: 120,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "Argon2 password hasher" }),
    };

    store.insert(entry1).await.unwrap();
    store.insert(entry2).await.unwrap();

    let results = search_engine.search("jwt_auth", None, 5).await;
    assert!(
        !results.is_empty(),
        "exact identifier query must return results"
    );
    assert_eq!(
        results[0].urn, "urn:baoclaw:artifact:auth:jwt_auth.rs",
        "exact technical term must rank #1 via BM25"
    );
}

#[tokio::test]
async fn test_natural_language_intent_matches_conceptual_deliverable() {
    let tmp = tempdir().unwrap();
    let ws_dir = tmp.path().join("security");
    tokio::fs::create_dir_all(ws_dir.join(".baoclaw"))
        .await
        .unwrap();

    let store = Arc::new(
        CatalogStore::open(ws_dir.join(".baoclaw").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    let search_config = CatalogSearchConfig {
        enabled: true,
        provider: None,
        max_doc_bytes: 65_536,
    };
    let search_engine = Arc::new(CatalogSearchEngine::new(&search_config));
    store.set_search_engine(search_engine.clone()).await;

    // Deliverable whose filename doesn't contain 'token' or 'validation'
    let entry = IndexEntry {
        urn: "urn:baoclaw:artifact:security:bearer_guard.rs".to_string(),
        category: IndexCategory::Artifact,
        name: "bearer_guard".to_string(),
        relative_path: PathBuf::from("src/bearer_guard.rs"),
        content_hash: "hash_bg".to_string(),
        size_bytes: 256,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({
            "description": "Verifies bearer tokens and validates JWT signatures"
        }),
    };

    let unrelated = IndexEntry {
        urn: "urn:baoclaw:artifact:security:db_migration.rs".to_string(),
        category: IndexCategory::Artifact,
        name: "db_migration".to_string(),
        relative_path: PathBuf::from("src/db_migration.rs"),
        content_hash: "hash_db".to_string(),
        size_bytes: 512,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({
            "description": "Postgres schema migration runner"
        }),
    };

    store.insert(entry).await.unwrap();
    store.insert(unrelated).await.unwrap();

    // Query with natural language intent: "token validation"
    let results = search_engine.search("token validation", None, 5).await;
    assert!(!results.is_empty(), "semantic search must return results");
    assert_eq!(
        results[0].urn, "urn:baoclaw:artifact:security:bearer_guard.rs",
        "conceptual query should discover the relevant deliverable"
    );
}

#[tokio::test]
async fn test_stale_deliverable_reflects_updated_badge() {
    let tmp = tempdir().unwrap();
    let ws_dir = tmp.path().join("service");
    tokio::fs::create_dir_all(ws_dir.join(".baoclaw"))
        .await
        .unwrap();

    let store = Arc::new(
        CatalogStore::open(ws_dir.join(".baoclaw").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    let search_config = CatalogSearchConfig {
        enabled: true,
        provider: None,
        max_doc_bytes: 65_536,
    };
    let search_engine = Arc::new(CatalogSearchEngine::new(&search_config));
    store.set_search_engine(search_engine.clone()).await;

    let urn = "urn:baoclaw:artifact:service:api_spec.json";
    let entry = IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: "api_spec".to_string(),
        relative_path: PathBuf::from("api_spec.json"),
        content_hash: "spec_hash".to_string(),
        size_bytes: 1024,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "OpenAPI endpoint specifications" }),
    };

    store.insert(entry).await.unwrap();

    // Before invalidation -> Fresh
    let initial_res = search_engine.search("api_spec", None, 5).await;
    assert_eq!(initial_res[0].freshness_badge, "🟢 Fresh");
    assert!(initial_res[0].is_fresh);

    // Invalidate
    store
        .invalidate(urn, "Upstream schema drift")
        .await
        .unwrap();

    // After invalidation -> Stale
    let stale_res = search_engine.search("api_spec", None, 5).await;
    assert_eq!(stale_res[0].freshness_badge, "🔴 Stale");
    assert!(!stale_res[0].is_fresh);
}

#[tokio::test]
async fn test_cross_project_fleet_discovery() {
    let tmp = tempdir().unwrap();
    let (backend_dir, store_backend, frontend_dir, _store_frontend, _fed) =
        setup_fleet_workspaces(&tmp).await;

    let search_config = CatalogSearchConfig {
        enabled: true,
        provider: None,
        max_doc_bytes: 65_536,
    };
    let search_engine = Arc::new(CatalogSearchEngine::new(&search_config));
    store_backend.set_search_engine(search_engine.clone()).await;

    // Backend deliverable
    let entry_backend = IndexEntry {
        urn: "urn:baoclaw:artifact:backend:jwt_verifier.rs".to_string(),
        category: IndexCategory::Artifact,
        name: "jwt_verifier".to_string(),
        relative_path: PathBuf::from("src/jwt_verifier.rs"),
        content_hash: "hash_b".to_string(),
        size_bytes: 100,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "Backend JWT authentication verifier" }),
    };

    // Frontend deliverable
    let entry_frontend = IndexEntry {
        urn: "urn:baoclaw:artifact:frontend:auth_provider.tsx".to_string(),
        category: IndexCategory::Artifact,
        name: "auth_provider".to_string(),
        relative_path: PathBuf::from("src/auth_provider.tsx"),
        content_hash: "hash_f".to_string(),
        size_bytes: 100,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "Frontend React authentication context" }),
    };

    // Index both projects into search engine
    search_engine
        .index_entry("backend", &backend_dir, &entry_backend, true)
        .await;
    search_engine
        .index_entry("frontend", &frontend_dir, &entry_frontend, true)
        .await;

    // Use CatalogTool with cross_project: true and hybrid: true
    let tool = CatalogTool::new(store_backend.clone());
    let ctx = make_test_context(backend_dir.clone());
    let progress = NoopProgress;

    let res = tool
        .call(
            json!({
                "action": "search",
                "query": "authentication",
                "cross_project": true,
                "hybrid": true
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let items: Vec<serde_json::Value> = serde_json::from_value(res.data).unwrap();
    assert_eq!(
        items.len(),
        2,
        "both backend and frontend auth deliverables must be found"
    );

    let projects: Vec<&str> = items
        .iter()
        .filter_map(|i| i.get("project").and_then(|p| p.as_str()))
        .collect();
    assert!(projects.contains(&"backend"));
    assert!(projects.contains(&"frontend"));
}

#[tokio::test]
async fn test_disabled_configuration_cleanly_falls_back() {
    let tmp = tempdir().unwrap();
    let ws_dir = tmp.path().join("local");
    tokio::fs::create_dir_all(ws_dir.join(".baoclaw"))
        .await
        .unwrap();

    let store = Arc::new(
        CatalogStore::open(ws_dir.join(".baoclaw").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    // Hybrid search is disabled by default
    let search_config = CatalogSearchConfig {
        enabled: false,
        provider: None,
        max_doc_bytes: 65_536,
    };
    let search_engine = Arc::new(CatalogSearchEngine::new(&search_config));
    store.set_search_engine(search_engine.clone()).await;

    let entry = IndexEntry {
        urn: "urn:baoclaw:artifact:local:report.md".to_string(),
        category: IndexCategory::Artifact,
        name: "audit_report".to_string(),
        relative_path: PathBuf::from("docs/report.md"),
        content_hash: "hash_rep".to_string(),
        size_bytes: 50,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "description": "Security audit report" }),
    };
    store.insert(entry).await.unwrap();

    let tool = CatalogTool::new(store.clone());
    let ctx = make_test_context(ws_dir.clone());
    let progress = NoopProgress;

    // Without "hybrid: true", falls back cleanly to keyword substring search
    let res = tool
        .call(
            json!({
                "action": "search",
                "query": "report"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    assert!(!res.is_error);
    let results_str = res.data.to_string();
    assert!(
        results_str.contains("urn:baoclaw:artifact:local:report.md"),
        "fallback substring match must return matching catalog entry"
    );
}
