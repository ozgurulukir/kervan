//! #1437: cross-surface resolution parity. The same query string must
//! resolve identically (or fail identically with candidate ids) on the
//! registry, ProjectTool, TeamTool, IPC-style handlers, and Catalog surfaces.

use std::path::Path;
use std::sync::Arc;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry};
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::CatalogStore;
use kervan_core::engine::kit::HeadlessEngineKit;
use kervan_core::engine::projects::{ProjectEntry, ProjectRegistry};
use kervan_core::tools::builtins::catalog_tool::CatalogTool;
use kervan_core::tools::builtins::project_tool::ProjectTool;
use kervan_core::tools::builtins::team_tool::TeamTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};

struct NoopProgress;
#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

fn tool_context(cwd: &Path) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: cwd.to_path_buf(),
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

struct Fixture {
    registry: Arc<ProjectRegistry>,
    federation: Arc<FederatedCatalog>,
    catalog_tool: CatalogTool,
    project_tool: ProjectTool,
    team_tool: TeamTool,
    cwds: Vec<String>,
    context: ToolContext,
}

/// Seed three controlled-id workspaces, each with an initialized catalog
/// store so `get_store_for_project` can succeed on every surface.
async fn fixture(temp: &Path) -> Fixture {
    let mut cwds = Vec::new();
    let mut seed = Vec::new();
    for (i, (id, desc, accessed)) in [
        ("abcd0001", "Alpha Core", "2026-01-02T00:00:00Z"),
        ("abcd0002", "Beta Core", "2026-01-01T00:00:00Z"),
        ("zzzz0003", "Gamma Service", "2026-01-03T00:00:00Z"),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = temp.join(format!("ws-{i}"));
        std::fs::create_dir_all(dir.join(".kervan")).unwrap();
        // Drop the writable store so the federation opens it read-only.
        let _ = CatalogStore::open(&dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        cwds.push(cwd.clone());
        seed.push(serde_json::json!({
            "id": id,
            "cwd": cwd,
            "description": desc,
            "created_at": "2026-01-01T00:00:00Z",
            "last_accessed": accessed,
        }));
    }
    let file = temp.join("projects.json");
    std::fs::write(&file, serde_json::json!(seed).to_string()).unwrap();
    let registry = Arc::new(ProjectRegistry::new_with_path(file));

    let local_store = Arc::new(
        CatalogStore::open(&Path::new(&cwds[0]).join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );
    let federation = Arc::new(FederatedCatalog::new(Arc::clone(&registry)));
    local_store.set_federation(Arc::clone(&federation)).await;

    let client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let team_tool = TeamTool::new_with_full_tools(client, vec![], HeadlessEngineKit::for_test())
        .with_project_registry(Arc::clone(&registry));

    let context = tool_context(Path::new(&cwds[0]));
    Fixture {
        registry: Arc::clone(&registry),
        federation,
        catalog_tool: CatalogTool::new(local_store),
        project_tool: ProjectTool::new(registry),
        team_tool,
        cwds,
        context,
    }
}

/// Resolve the same query across every surface and assert they agree on the
/// resolved cwd or on the error (including candidate ids on ambiguity).
async fn assert_cross_surface_agreement(fix: &Fixture, query: &str) {
    let expected = fix.registry.find_project(query).await;

    let project_tool = fix
        .project_tool
        .call(
            serde_json::json!({"operation": "get", "query": query}),
            &fix.context,
            &NoopProgress,
        )
        .await;
    let catalog_tool = fix
        .catalog_tool
        .call(
            serde_json::json!({"action": "list", "project": query}),
            &fix.context,
            &NoopProgress,
        )
        .await;
    let catalog_store = fix.federation.get_store_for_project(query).await;
    let team_tool = fix
        .team_tool
        .resolve_target_project(Some(query), &fix.context.cwd)
        .await;

    match expected {
        Ok(entry) => {
            let data = project_tool
                .unwrap_or_else(|e| panic!("ProjectTool({query}): {e}"))
                .data;
            assert_eq!(data["found"], true);
            assert_eq!(data["project"]["id"], entry.id, "ProjectTool({query})");
            assert_eq!(data["project"]["cwd"], entry.cwd, "ProjectTool({query})");

            catalog_tool.unwrap_or_else(|e| panic!("CatalogTool({query}): {e}"));
            catalog_store.unwrap_or_else(|e| panic!("FederatedCatalog({query}): {e}"));
            let (cwd, _, _) = team_tool.unwrap_or_else(|e| panic!("TeamTool({query}): {e}"));
            assert_eq!(cwd.to_string_lossy(), entry.cwd, "TeamTool({query})");
        }
        Err(err) => {
            let is_ambiguous = err.contains("Ambiguous");
            let pt_err = project_tool
                .expect_err(&format!("ProjectTool({query}) must fail like find_project"))
                .to_string();
            let ct_err = catalog_tool
                .expect_err(&format!("CatalogTool({query}) must fail like find_project"))
                .to_string();
            let fed_err = catalog_store
                .err()
                .unwrap_or_else(|| panic!("FederatedCatalog({query}) must fail like find_project"))
                .to_string();
            let team_err = team_tool
                .err()
                .unwrap_or_else(|| panic!("TeamTool({query}) must fail like find_project"))
                .to_string();
            let candidate_ids: Vec<&str> = if is_ambiguous {
                err.rsplit_once(": ")
                    .expect("ambiguity error lists candidate ids")
                    .1
                    .split(", ")
                    .collect()
            } else {
                Vec::new()
            };
            for surface_err in [&pt_err, &ct_err, &fed_err, &team_err] {
                if is_ambiguous {
                    assert!(
                        surface_err.contains("Ambiguous"),
                        "all surfaces must fail closed on ambiguity ({query}): {surface_err}"
                    );
                    for id in &candidate_ids {
                        assert!(
                            surface_err.contains(id),
                            "candidate id {id} missing from {surface_err}"
                        );
                    }
                } else {
                    assert!(
                        surface_err.contains("No registered project"),
                        "same not-found error on every surface ({query}): {surface_err}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn same_query_resolves_identically_across_all_surfaces() {
    let temp = tempfile::tempdir().unwrap();
    let fix = fixture(temp.path()).await;

    for query in [
        "abcd0001",
        "abcd",
        "zzzz",
        "1",
        "2",
        "3",
        "Core",
        "Gamma",
        "Gamma Service",
        "ws-0",
        "missing-project",
    ] {
        assert_cross_surface_agreement(&fix, query).await;
    }
    for cwd in fix.cwds.clone() {
        assert_cross_surface_agreement(&fix, &cwd).await;
    }
    let hash = kervan_core::engine::transcript::cwd_identity_hash(&fix.cwds[0]);
    assert_cross_surface_agreement(&fix, &hash[..8]).await;
    assert_cross_surface_agreement(&fix, &format!("{hash}-main")).await;
}

/// Regression: ambiguity never falls through to a later matching step on any
/// surface. "abcd" is an ambiguous id prefix, even though "abcd" is also an
/// exact description on a fourth entry.
#[tokio::test]
async fn ambiguous_prefix_errors_everywhere_even_with_a_description_collision() {
    let temp = tempfile::tempdir().unwrap();
    let fix = fixture(temp.path()).await;
    let extra = temp.path().join("ws-extra");
    std::fs::create_dir_all(extra.join(".kervan")).unwrap();
    let _ = CatalogStore::open(&extra.join(".kervan").join("catalog.jsonl"))
        .await
        .unwrap();
    let entry: ProjectEntry = fix
        .registry
        .register(extra.to_string_lossy().into_owned(), "abcd".to_string())
        .await
        .unwrap();
    assert_ne!(entry.id, "abcd0001");

    let err = fix.registry.find_project("abcd").await.unwrap_err();
    assert!(
        err.contains("abcd0001") && err.contains("abcd0002"),
        "{err}"
    );
    assert!(!err.contains(&entry.id), "must not fall through: {err}");
    assert_cross_surface_agreement(&fix, "abcd").await;
}

/// Regression (#1437): TeamTool's unregistered-directory fallback must not
/// fire on an ambiguity error, even when the query names an existing directory.
#[tokio::test]
async fn ambiguous_query_never_falls_back_to_existing_directory() {
    let temp = tempfile::tempdir().unwrap();
    let shared_dir = temp.path().join("shared-api");
    std::fs::create_dir_all(&shared_dir).unwrap();
    // The absolute path of an existing directory is also an ambiguous
    // description query, so every surface must fail with both candidate ids.
    let query = shared_dir.to_string_lossy().into_owned();
    let mut seed = Vec::new();
    for (i, id) in ["aaaa0001", "bbbb0002"].into_iter().enumerate() {
        let dir = temp.path().join(format!("ws-{i}"));
        std::fs::create_dir_all(dir.join(".kervan")).unwrap();
        let _ = CatalogStore::open(&dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap();
        seed.push(serde_json::json!({
            "id": id,
            "cwd": dir.to_string_lossy(),
            "description": format!("Shared API at {query}"),
            "created_at": "2026-01-01T00:00:00Z",
            "last_accessed": null,
        }));
    }
    let file = temp.path().join("projects.json");
    std::fs::write(&file, serde_json::json!(seed).to_string()).unwrap();
    let registry = Arc::new(ProjectRegistry::new_with_path(file));

    let local_store = Arc::new(
        CatalogStore::open(
            &temp
                .path()
                .join("ws-0")
                .join(".kervan")
                .join("catalog.jsonl"),
        )
        .await
        .unwrap(),
    );
    let federation = Arc::new(FederatedCatalog::new(Arc::clone(&registry)));
    local_store.set_federation(Arc::clone(&federation)).await;
    let client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let team_tool = TeamTool::new_with_full_tools(client, vec![], HeadlessEngineKit::for_test())
        .with_project_registry(Arc::clone(&registry));
    let fix = Fixture {
        context: tool_context(&temp.path().join("ws-0")),
        registry: Arc::clone(&registry),
        federation,
        catalog_tool: CatalogTool::new(local_store),
        project_tool: ProjectTool::new(registry),
        team_tool,
        cwds: Vec::new(),
    };

    assert!(
        shared_dir.is_dir(),
        "test precondition: query is a real dir"
    );
    assert_cross_surface_agreement(&fix, &query).await;
}

/// Regression (#1437): `update_description`'s ambiguous-prefix error must list
/// candidate ids on both the ProjectTool and IPC surfaces.
#[tokio::test]
async fn update_description_ambiguity_lists_candidate_ids() {
    let temp = tempfile::tempdir().unwrap();
    let fix = fixture(temp.path()).await;

    let err = fix
        .project_tool
        .call(
            serde_json::json!({
                "operation": "update",
                "project_id": "abcd",
                "description": "changed"
            }),
            &fix.context,
            &NoopProgress,
        )
        .await
        .expect_err("ambiguous update must fail")
        .to_string();
    assert!(err.contains("Ambiguous"), "{err}");
    assert!(
        err.contains("abcd0001") && err.contains("abcd0002"),
        "{err}"
    );
}

/// Regression (#1437): the federated catalog's store cache is keyed by the
/// resolved project id, not by the raw query alias. A 1-based display index can
/// name a different project after a `touch`, so an alias-keyed cache hit would
/// disagree with `find_project` and the other surfaces.
#[tokio::test]
async fn catalog_store_cache_follows_the_resolved_project_id() {
    let temp = tempfile::tempdir().unwrap();
    let mut cwds = Vec::new();
    let mut seed = Vec::new();
    for (i, (id, accessed)) in [
        ("aaaa0001", "2026-01-01T00:00:00Z"),
        ("bbbb0002", "2026-01-02T00:00:00Z"),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = temp.path().join(format!("ws-{i}"));
        std::fs::create_dir_all(dir.join(".kervan")).unwrap();
        let store = CatalogStore::open(dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap();
        store
            .insert(IndexEntry {
                urn: format!("urn:kervan:artifact:ws-{i}:doc"),
                category: IndexCategory::Artifact,
                name: format!("doc-{i}"),
                relative_path: Path::new(&format!("doc-{i}.md")).to_path_buf(),
                content_hash: IndexEntry::compute_sha256(format!("doc-{i}").as_bytes()),
                size_bytes: 6,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: Default::default(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        store.flush_export().await.unwrap();
        drop(store);
        let cwd = dir.to_string_lossy().into_owned();
        cwds.push(cwd.clone());
        seed.push(serde_json::json!({
            "id": id,
            "cwd": cwd,
            "description": if i == 0 { "Alpha Workspace" } else { "Beta Workspace" },
            "created_at": "2026-01-01T00:00:00Z",
            "last_accessed": accessed,
        }));
    }
    let file = temp.path().join("projects.json");
    std::fs::write(&file, serde_json::json!(seed).to_string()).unwrap();
    let registry = Arc::new(ProjectRegistry::new_with_path(file));
    let federation = FederatedCatalog::new(Arc::clone(&registry));

    assert_eq!(registry.find_project("1").await.unwrap().id, "bbbb0002");
    let first = federation.get_store_for_project("1").await.unwrap();
    assert!(first.get("urn:kervan:artifact:ws-1:doc").await.is_some());

    registry.touch(&cwds[0]).await.unwrap();
    assert_eq!(registry.find_project("1").await.unwrap().id, "aaaa0001");
    let second = federation.get_store_for_project("1").await.unwrap();
    assert!(
        second.get("urn:kervan:artifact:ws-0:doc").await.is_some(),
        "cached store must follow the resolved project id"
    );
    assert!(second.get("urn:kervan:artifact:ws-1:doc").await.is_none());
}
