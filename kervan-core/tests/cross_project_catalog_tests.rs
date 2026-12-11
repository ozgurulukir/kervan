//! Integration tests for cross-project catalog federation, asset resolution,
//! causality lineage stitching, and deliverable freshness gates (Plan 16).

use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::federation::{FederatedCatalog, FleetStatusReport};
use kervan_core::engine::catalog::policy::FreshnessStatus;
use kervan_core::engine::catalog::CatalogStore;
use kervan_core::engine::kit::HeadlessEngineKit;
use kervan_core::engine::projects::ProjectRegistry;
use kervan_core::tools::builtins::team_tool::TeamTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};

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

fn make_test_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        max_retries: None,
        api_path: None,
    }))
}

/// Helper to set up two hermetic project workspaces with a registered projects.json
async fn setup_two_projects(
    tmp: &tempfile::TempDir,
) -> (
    PathBuf,
    Arc<CatalogStore>,
    PathBuf,
    Arc<CatalogStore>,
    Arc<ProjectRegistry>,
    Arc<FederatedCatalog>,
) {
    let proj_a_dir = tmp.path().join("backend");
    let proj_b_dir = tmp.path().join("frontend");
    tokio::fs::create_dir_all(proj_a_dir.join(".kervan"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(proj_b_dir.join(".kervan"))
        .await
        .unwrap();

    let cat_a_file = proj_a_dir.join(".kervan").join("catalog.jsonl");
    let cat_b_file = proj_b_dir.join(".kervan").join("catalog.jsonl");

    let store_a = Arc::new(CatalogStore::open(&cat_a_file).await.unwrap());
    let store_b = Arc::new(CatalogStore::open(&cat_b_file).await.unwrap());

    let reg_file = tmp.path().join("projects.json");
    let registry = Arc::new(ProjectRegistry::new_with_path(reg_file));

    registry
        .register(
            proj_a_dir.to_string_lossy().to_string(),
            "Backend Service".to_string(),
        )
        .await
        .unwrap();

    registry
        .register(
            proj_b_dir.to_string_lossy().to_string(),
            "Frontend App".to_string(),
        )
        .await
        .unwrap();

    let federated = Arc::new(FederatedCatalog::new(registry.clone()));
    federated
        .register_store("backend", (*store_a).clone())
        .await;
    federated
        .register_store("frontend", (*store_b).clone())
        .await;
    store_a.set_federation(federated.clone()).await;
    store_b.set_federation(federated.clone()).await;

    (
        proj_a_dir, store_a, proj_b_dir, store_b, registry, federated,
    )
}

#[tokio::test]
async fn cross_project_urn_resolves_across_registered_workspaces() {
    let tmp = tempdir().unwrap();
    let (proj_a_dir, store_a, _proj_b_dir, store_b, _reg, federated) =
        setup_two_projects(&tmp).await;

    // Create a deliverable in project A (backend)
    let api_file = proj_a_dir.join("api").join("schema.json");
    tokio::fs::create_dir_all(api_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&api_file, b"{\"openapi\": \"3.0.0\"}")
        .await
        .unwrap();

    let entry_a = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: IndexEntry::compute_sha256(b"{\"openapi\": \"3.0.0\"}"),
        size_bytes: 20,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "backend".to_string(),
            agent_id: Some("architect".to_string()),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "deliverable_type": "api_contract",
            "format": "json"
        }),
    };
    store_a.insert(entry_a.clone()).await.unwrap();

    // 1. Resolve directly via FederatedCatalog coordinator
    let resolved = federated
        .get("urn:kervan:artifact:backend:api-schema")
        .await;
    assert!(
        resolved.is_some(),
        "FederatedCatalog must resolve cross-project URN"
    );
    let resolved_entry = resolved.unwrap();
    assert_eq!(resolved_entry.urn, "urn:kervan:artifact:backend:api-schema");
    assert_eq!(resolved_entry.name, "api-schema");

    // 2. Resolve transparently via Store B (frontend)
    let from_store_b = store_b.get("urn:kervan:artifact:backend:api-schema").await;
    assert!(
        from_store_b.is_some(),
        "Store B must delegate cross-project URN to federation"
    );
    assert_eq!(from_store_b.unwrap().name, "api-schema");
}

#[tokio::test]
async fn cross_project_why_stitches_upstream_causality_dag() {
    let tmp = tempdir().unwrap();
    let (proj_a_dir, store_a, proj_b_dir, store_b, _reg, _federated) =
        setup_two_projects(&tmp).await;

    // Upstream deliverable in project A
    let api_file = proj_a_dir.join("api").join("schema.json");
    tokio::fs::create_dir_all(api_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&api_file, b"{\"openapi\": \"3.0.0\"}")
        .await
        .unwrap();
    let upstream_hash = IndexEntry::compute_sha256(b"{\"openapi\": \"3.0.0\"}");

    let entry_a = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: upstream_hash.clone(),
        size_bytes: 20,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "backend".to_string(),
            agent_id: Some("architect".to_string()),
            ..Default::default()
        },
        metadata: serde_json::json!({}),
    };
    store_a.insert(entry_a).await.unwrap();

    // Downstream deliverable in project B consuming project A's deliverable
    let client_file = proj_b_dir.join("src").join("api_client.ts");
    tokio::fs::create_dir_all(client_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&client_file, b"export class ApiClient {}")
        .await
        .unwrap();
    let downstream_hash = IndexEntry::compute_sha256(b"export class ApiClient {}");

    let entry_b = IndexEntry {
        urn: "urn:kervan:artifact:frontend:api-client".to_string(),
        category: IndexCategory::Artifact,
        name: "api-client".to_string(),
        relative_path: PathBuf::from("src/api_client.ts"),
        content_hash: downstream_hash,
        size_bytes: 26,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "frontend".to_string(),
            agent_id: Some("frontend-dev".to_string()),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "dependencies": ["urn:kervan:artifact:backend:api-schema"],
            "input_hashes": {
                "urn:kervan:artifact:backend:api-schema": upstream_hash
            }
        }),
    };
    store_b.insert(entry_b).await.unwrap();

    // Query why on downstream deliverable in store B
    let why_res = store_b
        .why("urn:kervan:artifact:frontend:api-client", None)
        .await;
    assert!(why_res.is_ok(), "why query must succeed");
    let why_explanation = why_res.unwrap();

    // Target must match
    assert_eq!(
        why_explanation.target_urn,
        "urn:kervan:artifact:frontend:api-client"
    );

    // Notes must document cross-project lineage stitching
    let has_stitched_note = why_explanation
        .notes
        .iter()
        .any(|n| n.contains("backend") || n.contains("stitched"));
    assert!(
        has_stitched_note,
        "Why notes must include cross-project stitching: {:?}",
        why_explanation.notes
    );
}

#[tokio::test]
async fn cross_project_freshness_detects_upstream_invalidation() {
    let tmp = tempdir().unwrap();
    let (proj_a_dir, store_a, proj_b_dir, store_b, _reg, _federated) =
        setup_two_projects(&tmp).await;

    // Upstream deliverable v1 in Project A
    let api_file = proj_a_dir.join("api").join("schema.json");
    tokio::fs::create_dir_all(api_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&api_file, b"{\"v\": 1}").await.unwrap();
    let hash_v1 = IndexEntry::compute_sha256(b"{\"v\": 1}");

    let entry_a_v1 = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: hash_v1.clone(),
        size_bytes: 8,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_a.insert(entry_a_v1).await.unwrap();

    // Downstream deliverable in Project B recorded against v1 hash
    let client_file = proj_b_dir.join("src").join("api_client.ts");
    tokio::fs::create_dir_all(client_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&client_file, b"client_code")
        .await
        .unwrap();

    let entry_b = IndexEntry {
        urn: "urn:kervan:artifact:frontend:api-client".to_string(),
        category: IndexCategory::Artifact,
        name: "api-client".to_string(),
        relative_path: PathBuf::from("src/api_client.ts"),
        content_hash: IndexEntry::compute_sha256(b"client_code"),
        size_bytes: 11,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({
            "dependencies": ["urn:kervan:artifact:backend:api-schema"],
            "input_hashes": {
                "urn:kervan:artifact:backend:api-schema": hash_v1
            }
        }),
    };
    store_b.insert(entry_b).await.unwrap();

    // 1. Initially, downstream must be Fresh
    let initial_status = store_b
        .check_freshness("urn:kervan:artifact:frontend:api-client", &proj_b_dir, None)
        .await;
    assert_eq!(initial_status, Some(FreshnessStatus::Fresh));

    // 2. Modify upstream deliverable in Project A (v2)
    tokio::fs::write(&api_file, b"{\"v\": 2, \"modified\": true}")
        .await
        .unwrap();
    let hash_v2 = IndexEntry::compute_sha256(b"{\"v\": 2, \"modified\": true}");

    let entry_a_v2 = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: hash_v2,
        size_bytes: 28,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_a.insert(entry_a_v2).await.unwrap();

    // 3. Downstream check_freshness must detect upstream hash change and report Stale
    let modified_status = store_b
        .check_freshness("urn:kervan:artifact:frontend:api-client", &proj_b_dir, None)
        .await;
    assert!(
        matches!(modified_status, Some(FreshnessStatus::Stale(_))),
        "Downstream deliverable must become stale when upstream input hash changes"
    );
}

#[tokio::test]
async fn team_tool_enforces_cross_project_deliverable_freshness_gate() {
    let tmp = tempdir().unwrap();
    let (proj_a_dir, store_a, proj_b_dir, store_b, _reg, _federated) =
        setup_two_projects(&tmp).await;

    // Upstream deliverable in Project A
    let api_file = proj_a_dir.join("api").join("schema.json");
    tokio::fs::create_dir_all(api_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&api_file, b"{\"openapi\": \"3.0.0\"}")
        .await
        .unwrap();
    let hash_a = IndexEntry::compute_sha256(b"{\"openapi\": \"3.0.0\"}");

    let entry_a = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: hash_a,
        size_bytes: 20,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_a.insert(entry_a.clone()).await.unwrap();

    let client = make_test_client();
    let mut kit = HeadlessEngineKit::for_test();
    kit.catalog = Some(store_b.clone());

    let tool = TeamTool::new_with_full_tools(client, vec![], kit);
    let ctx = make_test_context(proj_b_dir.clone());
    let progress = NoopProgress;

    // Scenario 1: Missing required deliverable fails fast with actionable error
    let missing_req_input = serde_json::json!({
        "task": "Build client from contract",
        "required_deliverables": ["urn:kervan:artifact:backend:non-existent"]
    });
    let missing_res = tool.call(missing_req_input, &ctx, &progress).await;
    assert!(
        missing_res.is_err(),
        "Missing deliverable must fail pre-flight gate"
    );
    let err_msg = missing_res.unwrap_err().to_string();
    assert!(
        err_msg.contains("missing") || err_msg.contains("not found"),
        "Error message must specify deliverable is missing: {}",
        err_msg
    );

    // Scenario 2: Stale required deliverable fails fast with actionable error
    store_a
        .invalidate(
            "urn:kervan:artifact:backend:api-schema",
            "Breaking schema change",
        )
        .await
        .unwrap();
    let stale_req_input = serde_json::json!({
        "task": "Build client from contract",
        "required_deliverables": ["urn:kervan:artifact:backend:api-schema"]
    });
    let stale_res = tool.call(stale_req_input, &ctx, &progress).await;
    assert!(
        stale_res.is_err(),
        "Stale deliverable must fail pre-flight gate"
    );
    let stale_err = stale_res.unwrap_err().to_string();
    assert!(
        stale_err.contains("stale"),
        "Error message must specify deliverable is stale: {}",
        stale_err
    );

    // Scenario 3: Valid and fresh required deliverable passes pre-flight gate
    store_a.insert(entry_a.clone()).await.unwrap();

    let client_file = proj_b_dir.join("src").join("client.ts");
    tokio::fs::create_dir_all(client_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&client_file, b"client").await.unwrap();
    let entry_b = IndexEntry {
        urn: "urn:kervan:artifact:frontend:client".to_string(),
        category: IndexCategory::Artifact,
        name: "client.ts".to_string(),
        relative_path: PathBuf::from("src/client.ts"),
        content_hash: IndexEntry::compute_sha256(b"client"),
        size_bytes: 6,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_b.insert(entry_b).await.unwrap();

    let fresh_req_input = serde_json::json!({
        "task": "Build client from contract",
        "if_stale": true,
        "deliverables": ["src/client.ts"],
        "required_deliverables": ["urn:kervan:artifact:backend:api-schema"]
    });
    let fresh_res = tool.call(fresh_req_input, &ctx, &progress).await.unwrap();
    assert_eq!(
        fresh_res.data.get("status").and_then(|v| v.as_str()),
        Some("skipped"),
        "When fresh deliverable passes gate, task should skip if fresh"
    );
}

#[tokio::test]
async fn catalog_fleet_status_aggregates_health_across_workspaces() {
    let tmp = tempdir().unwrap();
    let (proj_a_dir, store_a, proj_b_dir, store_b, _reg, federated) =
        setup_two_projects(&tmp).await;

    // Project A has 1 deliverable
    let api_file = proj_a_dir.join("api").join("schema.json");
    tokio::fs::create_dir_all(api_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&api_file, b"{\"v\": 1}").await.unwrap();

    let entry_a = IndexEntry {
        urn: "urn:kervan:artifact:backend:api-schema".to_string(),
        category: IndexCategory::Artifact,
        name: "api-schema".to_string(),
        relative_path: PathBuf::from("api/schema.json"),
        content_hash: IndexEntry::compute_sha256(b"{\"v\": 1}"),
        size_bytes: 8,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_a.insert(entry_a).await.unwrap();

    // Project B has 1 deliverable
    let client_file = proj_b_dir.join("src").join("client.ts");
    tokio::fs::create_dir_all(client_file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&client_file, b"client").await.unwrap();

    let entry_b = IndexEntry {
        urn: "urn:kervan:artifact:frontend:client".to_string(),
        category: IndexCategory::Artifact,
        name: "client".to_string(),
        relative_path: PathBuf::from("src/client.ts"),
        content_hash: IndexEntry::compute_sha256(b"client"),
        size_bytes: 6,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    store_b.insert(entry_b).await.unwrap();

    // Query fleet status across workspaces
    let report: FleetStatusReport = federated.fleet_status().await.unwrap();
    assert_eq!(report.projects.len(), 2, "Report must cover both projects");

    let table_output = report.render_text();
    assert!(table_output.contains("backend") || table_output.contains("Backend Service"));
    assert!(table_output.contains("frontend") || table_output.contains("Frontend App"));

    let json_output = report.render_json();
    let json_val: serde_json::Value = serde_json::from_str(&json_output).unwrap();
    assert!(json_val.get("projects").is_some());
    assert_eq!(
        json_val.get("projects").unwrap().as_array().unwrap().len(),
        2
    );
}

#[tokio::test]
async fn uninitialized_project_fails_with_actionable_guard_error() {
    let tmp = tempdir().unwrap();
    let (_proj_a_dir, _store_a, _proj_b_dir, _store_b, registry, federated) =
        setup_two_projects(&tmp).await;

    // Register a 3rd workspace with no .kervan folder
    let proj_c_dir = tmp.path().join("uninitialized-service");
    tokio::fs::create_dir_all(&proj_c_dir).await.unwrap();

    registry
        .register(
            proj_c_dir.to_string_lossy().to_string(),
            "Uninitialized Service".to_string(),
        )
        .await
        .unwrap();

    // 1. get_store_for_project must return actionable NotFound error instead of raw SQLite error
    let store_res = federated
        .get_store_for_project("uninitialized-service")
        .await;
    assert!(
        store_res.is_err(),
        "Uninitialized project store resolution must fail"
    );
    let err_msg = match store_res {
        Err(e) => e.to_string(),
        Ok(_) => unreachable!(),
    };
    assert!(
        err_msg.contains("does not have a catalog database initialized"),
        "Error message must specify catalog is not initialized: {}",
        err_msg
    );

    // 2. fleet_status must handle uninitialized project gracefully without error
    let fleet_report = federated.fleet_status().await.unwrap();
    assert_eq!(fleet_report.projects.len(), 3);
    let uninit_status = fleet_report
        .projects
        .iter()
        .find(|p| p.project_slug == "uninitialized-service")
        .expect("uninitialized project must be reported in fleet");
    assert_eq!(uninit_status.artifact_count, 0);
    assert_eq!(
        uninit_status.stale_reasons,
        vec!["Catalog not initialized".to_string()]
    );
}

#[tokio::test]
async fn read_only_foreign_store_isolation_rejects_mutations() {
    let tmp = tempdir().unwrap();
    let (_proj_a_dir, _store_a, _proj_b_dir, _store_b, registry, _federated) =
        setup_two_projects(&tmp).await;

    // Open a fresh federation coordinator without pre-registered stores
    // so get_store_for_project opens the database from disk via open_read_only
    let fresh_federation = Arc::new(FederatedCatalog::new(registry));
    let foreign_store = fresh_federation
        .get_store_for_project("backend")
        .await
        .expect("must open foreign store from disk");

    assert!(
        foreign_store.is_read_only(),
        "Stores opened from disk across project boundaries must be read-only"
    );

    // 1. Mutation via insert must fail with actionable guard error
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:backend:illegal".to_string(),
        category: IndexCategory::Artifact,
        name: "illegal".to_string(),
        relative_path: PathBuf::from("api/illegal.json"),
        content_hash: "12345".to_string(),
        size_bytes: 10,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };
    let insert_res = foreign_store.insert(entry).await;
    assert!(insert_res.is_err());
    assert!(insert_res
        .unwrap_err()
        .to_string()
        .contains("read-only mode"));

    // 2. Mutation via remove must fail
    let remove_res = foreign_store
        .remove("urn:kervan:artifact:backend:api-schema")
        .await;
    assert!(remove_res.is_err());
    assert!(remove_res
        .unwrap_err()
        .to_string()
        .contains("read-only mode"));

    // 3. Mutation via invalidate must fail
    let invalid_res = foreign_store
        .invalidate("urn:kervan:artifact:backend:api-schema", "external reason")
        .await;
    assert!(invalid_res.is_err());
    assert!(invalid_res
        .unwrap_err()
        .to_string()
        .contains("read-only mode"));

    // 4. Compact on read-only store must be a safe no-op returning 0
    let compact_res = foreign_store.compact().await;
    assert_eq!(compact_res.unwrap(), 0);

    // 5. Invalidate recursive on read-only store must return empty Vec and never mutate
    let rec_res = foreign_store
        .invalidate_recursive("urn:kervan:artifact:backend:api-schema")
        .await;
    assert!(rec_res.is_empty());

    // 6. propagate_invalidation must execute cleanly without panic or mutation on read-only stores
    let prop_res = fresh_federation
        .propagate_invalidation("urn:kervan:artifact:backend:api-schema")
        .await;
    assert!(prop_res.is_empty());
}

#[tokio::test]
async fn windows_path_separators_fleet_status_and_indexer_slug_regression() {
    let tmp = tempdir().unwrap();
    let (_proj_a_dir, _store_a, _proj_b_dir, _store_b, registry, federated) =
        setup_two_projects(&tmp).await;

    // Register a project with Windows backslash separators (#315)
    registry
        .register(
            r"C:\Users\runneradmin\AppData\Local\Temp\windows-uninit-service".to_string(),
            "Windows Uninitialized Service".to_string(),
        )
        .await
        .unwrap();

    let fleet_report = federated.fleet_status().await.unwrap();
    let uninit_status = fleet_report
        .projects
        .iter()
        .find(|p| p.project_slug == "windows-uninit-service")
        .expect("windows-path project must be reported with parsed slug in fleet");
    assert_eq!(uninit_status.artifact_count, 0);
    assert_eq!(
        uninit_status.stale_reasons,
        vec!["Catalog not initialized".to_string()]
    );
}
