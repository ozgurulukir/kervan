use super::*;
use crate::engine::catalog::{IndexCategory, IndexEntry, Provenance};
use chrono::Utc;
use std::path::PathBuf;

// #963: the selector is exhaustive by construction — urn wins when
// both are supplied, and neither-supplied is a typed error carrying
// the historical message, never a panic.
#[test]
fn catalog_selector_precedence_and_missing_pair_error() {
    let both = json!({"urn": "urn:kervan:x", "path": "a/b.md"});
    match CatalogSelector::from_input(&both, "get").unwrap() {
        CatalogSelector::ByUrn(urn) => assert_eq!(urn, "urn:kervan:x"),
        other => panic!("urn must win, got {}", other.describe()),
    }
    let path_only = json!({"path": "a/b.md"});
    match CatalogSelector::from_input(&path_only, "why").unwrap() {
        CatalogSelector::ByPath(p) => assert_eq!(p, "a/b.md"),
        other => panic!("path expected, got {}", other.describe()),
    }
    let err = CatalogSelector::from_input(&json!({}), "history").unwrap_err();
    match err {
        ToolError::ExecutionFailed(msg) => {
            assert_eq!(
                msg,
                "Action 'history' requires either 'urn' or 'path' argument"
            );
        }
        other => panic!("expected ExecutionFailed, got {other:?}"),
    }
}

struct NoopProgress;

#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

fn make_test_context() -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: PathBuf::from("/tmp"),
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

// Regression (issue #633): `limit` came straight from the tool input and
// rode into the hybrid engine's `fetch_k = limit * 3`, so `u64::MAX`
// aborted the daemon (overflow checks on, `panic = "abort"`).
#[test]
fn test_parse_limit_clamps_every_site() {
    // `u64::MAX` on the JSON tool path can never reach an unchecked cast.
    assert_eq!(
        parse_limit(&json!({ "limit": u64::MAX }), None),
        Some(CATALOG_MAX_LIMIT)
    );
    assert_eq!(
        parse_limit(&json!({ "limit": u64::MAX }), Some(20)),
        Some(CATALOG_MAX_LIMIT)
    );
    // Ordinary values are untouched, an absent key keeps the default, and
    // an explicit 0 keeps its "no rows" meaning.
    assert_eq!(parse_limit(&json!({ "limit": 5 }), Some(20)), Some(5));
    assert_eq!(parse_limit(&json!({}), Some(20)), Some(20));
    assert_eq!(parse_limit(&json!({}), None), None);
    assert_eq!(parse_limit(&json!({ "limit": 0 }), Some(20)), Some(0));
}

// Regression (issue #633), end-to-end through `Tool::call`: the hybrid
// branch is caller-selectable with `hybrid: true`, and it hands `limit`
// straight to `CatalogSearchEngine::search`.
#[tokio::test]
async fn test_search_huge_limit_through_tool_path_is_bounded() {
    let engine = Arc::new(crate::engine::catalog::search::CatalogSearchEngine::new(
        &crate::config::CatalogSearchConfig::default(),
    ));
    let store = Arc::new(CatalogStore::new_in_memory().with_search_engine(engine));
    store
        .insert(IndexEntry {
            urn: "urn:kervan:artifact:test:audit".to_string(),
            category: IndexCategory::Artifact,
            name: "Audit Deliverable".to_string(),
            relative_path: PathBuf::from("docs/audit.html"),
            content_hash: "abcd".to_string(),
            size_bytes: 200,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        })
        .await
        .unwrap();

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    for input in [
        json!({ "action": "search", "query": "audit", "hybrid": true, "limit": u64::MAX }),
        json!({ "action": "search", "query": "audit", "cross_project": true, "hybrid": true, "limit": u64::MAX }),
        json!({ "action": "history", "urn": "urn:kervan:artifact:test:audit", "limit": u64::MAX }),
    ] {
        let result = tool
            .call(input.clone(), &ctx, &prog)
            .await
            .unwrap_or_else(|e| panic!("input {input} errored: {e}"));
        assert!(!result.is_error, "input {input}");
        if let Some(items) = result.data.as_array() {
            assert!(
                items.len() <= CATALOG_MAX_LIMIT,
                "input {input} returned {} rows",
                items.len()
            );
        }
    }
}

#[tokio::test]
async fn test_catalog_tool_search_and_get() {
    let store = Arc::new(CatalogStore::new_in_memory());

    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:audit".to_string(),
        category: IndexCategory::Artifact,
        name: "Audit Deliverable".to_string(),
        relative_path: PathBuf::from("docs/audit.html"),
        content_hash: "abcd".to_string(),
        size_bytes: 200,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({}),
    };
    store.insert(entry).await.unwrap();

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    // Verify read-only & concurrency flags for headless safety
    assert!(tool.is_read_only(&json!({})));
    assert!(tool.is_concurrency_safe(&json!({})));

    // Test search
    let search_res = tool
        .call(
            json!({
                "action": "search",
                "query": "audit"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!search_res.is_error);
    let search_str = search_res.data.to_string();
    assert!(search_str.contains("urn:kervan:artifact:test:audit"));

    // Test get by urn
    let get_res = tool
        .call(
            json!({
                "action": "get",
                "urn": "urn:kervan:artifact:test:audit"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!get_res.is_error);
    assert_eq!(
        get_res.data.get("name").and_then(|v| v.as_str()),
        Some("Audit Deliverable")
    );

    // Test get by path
    let get_path_res = tool
        .call(
            json!({
                "action": "get",
                "path": "docs/audit.html"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!get_path_res.is_error);
    assert_eq!(
        get_path_res.data.get("name").and_then(|v| v.as_str()),
        Some("Audit Deliverable")
    );

    // Test status / freshness action
    let status_res = tool
        .call(
            json!({
                "action": "status",
                "urn": "urn:kervan:artifact:test:audit"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!status_res.is_error);
    // File does not physically exist in ctx.cwd (/tmp), so it reports Missing
    assert_eq!(
        status_res.data.get("is_fresh").and_then(|v| v.as_bool()),
        Some(false)
    );
    let status_val = status_res.data.get("status").unwrap().to_string();
    assert!(status_val.contains("missing"));
}

#[tokio::test]
async fn test_catalog_tool_status_fresh_by_path() {
    let temp = tempfile::tempdir().unwrap();
    let report_path = temp.path().join("docs").join("report.md");
    tokio::fs::create_dir_all(report_path.parent().unwrap())
        .await
        .unwrap();
    let content = b"# Fresh Audit Deliverable";
    tokio::fs::write(&report_path, content).await.unwrap();
    let content_hash = IndexEntry::compute_sha256(content);

    let store = Arc::new(CatalogStore::new_in_memory());
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:report".to_string(),
        category: IndexCategory::Artifact,
        name: "Report".to_string(),
        relative_path: PathBuf::from("docs/report.md"),
        content_hash,
        size_bytes: content.len() as u64,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({}),
    };
    store.insert(entry).await.unwrap();

    let tool = CatalogTool::new(store);
    let mut ctx = make_test_context();
    ctx.cwd = temp.path().to_path_buf();
    let prog = NoopProgress;

    // Query by relative path with ./ prefix
    let res = tool
        .call(
            json!({
                "action": "status",
                "path": "./docs/report.md"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(
        res.data.get("is_fresh").and_then(|v| v.as_bool()),
        Some(true)
    );

    // Query by absolute path within workspace
    let abs_str = report_path.to_str().unwrap();
    let res_abs = tool
        .call(
            json!({
                "action": "status",
                "path": abs_str
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res_abs.is_error);
    assert_eq!(
        res_abs.data.get("is_fresh").and_then(|v| v.as_bool()),
        Some(true)
    );
}

#[tokio::test]
async fn test_catalog_tool_history_and_why() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("catalog.jsonl");
    let store = Arc::new(CatalogStore::open(&db_path).await.unwrap());

    let spec_entry = IndexEntry {
        urn: "urn:kervan:artifact:test:spec".to_string(),
        category: IndexCategory::Artifact,
        name: "Spec".to_string(),
        relative_path: PathBuf::from("docs/spec.md"),
        content_hash: "hash_spec".to_string(),
        size_bytes: 50,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({}),
    };
    store.insert(spec_entry).await.unwrap();

    let target_entry = IndexEntry {
        urn: "urn:kervan:artifact:test:target".to_string(),
        category: IndexCategory::Artifact,
        name: "Target Deliverable".to_string(),
        relative_path: PathBuf::from("docs/target.md"),
        content_hash: "hash123".to_string(),
        size_bytes: 100,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "dependencies": ["urn:kervan:artifact:test:spec"] }),
    };
    store.insert(target_entry).await.unwrap();

    // Invalidate via upstream spec
    store
        .invalidate_recursive("urn:kervan:artifact:test:spec")
        .await;

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    // Verify read-only invariant for headless agent safety
    assert!(tool.is_read_only(&json!({ "action": "history" })));
    assert!(tool.is_read_only(&json!({ "action": "why" })));
    assert!(tool.is_concurrency_safe(&json!({ "action": "why" })));

    // Test action: history
    let res_hist = tool
        .call(
            json!({
                "action": "history",
                "urn": "urn:kervan:artifact:test:target"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res_hist.is_error);
    assert_eq!(
        res_hist.data.get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:test:target")
    );
    let count = res_hist.data.get("count").and_then(|v| v.as_u64()).unwrap();
    assert!(count >= 2);

    // Test action: why
    let res_why = tool
        .call(
            json!({
                "action": "why",
                "urn": "urn:kervan:artifact:test:target"
            }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res_why.is_error);
    assert_eq!(
        res_why.data.get("is_stale").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        res_why.data.get("target_urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:test:target")
    );
}

/// Create a workspace with a file-backed catalog store holding one fresh
/// artifact; the store is dropped so foreign read-only opens succeed.
async fn seed_workspace(root: &Path, urn: &str, name: &str, rel: &str) {
    let cat_path = root.join(".kervan").join("catalog.jsonl");
    let store = CatalogStore::open(&cat_path).await.unwrap();

    let file = root.join(rel);
    tokio::fs::create_dir_all(file.parent().unwrap())
        .await
        .unwrap();
    let content = format!("# {name}");
    tokio::fs::write(&file, content.as_bytes()).await.unwrap();

    let entry = IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: std::path::PathBuf::from(rel),
        content_hash: IndexEntry::compute_sha256(content.as_bytes()),
        size_bytes: content.len() as u64,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({}),
    };
    store.insert(entry).await.unwrap();
}

async fn cross_project_fixture(
    temp: &Path,
) -> (
    Arc<CatalogStore>,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    use crate::engine::catalog::FederatedCatalog;

    let local_root = temp.join("local-ws");
    let alpha = temp.join("alpha");
    let beta = temp.join("beta");

    seed_workspace(
        &local_root,
        "urn:kervan:artifact:local-ws:report",
        "local-report",
        "docs/local.md",
    )
    .await;
    seed_workspace(
        &alpha,
        "urn:kervan:artifact:alpha:doc",
        "alpha-doc",
        "docs/a.md",
    )
    .await;
    seed_workspace(
        &beta,
        "urn:kervan:artifact:beta:doc",
        "beta-doc",
        "docs/b.md",
    )
    .await;

    let local_store = Arc::new(
        CatalogStore::open(&local_root.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap(),
    );

    let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
        temp.join("projects.json"),
    ));
    for cwd in [&local_root, &alpha, &beta] {
        reg.register(cwd.to_string_lossy().to_string(), "fixture".to_string())
            .await
            .unwrap();
    }

    let fed = FederatedCatalog::new(reg).with_local_store("local-ws", (*local_store).clone());
    local_store.set_federation(Arc::new(fed)).await;

    (local_store, local_root, alpha, beta)
}

#[tokio::test]
async fn test_catalog_tool_cross_project_list_search_and_status() {
    let temp = tempfile::tempdir().unwrap();
    let (local_store, local_root, _alpha, _beta) = cross_project_fixture(temp.path()).await;

    let tool = CatalogTool::new(local_store);
    let mut ctx = make_test_context();
    ctx.cwd = local_root.clone();
    let prog = NoopProgress;

    // cross_project list merges every project's store, labeled per project
    let res = tool
        .call(
            json!({"action": "list", "cross_project": true}),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    let arr = res.data.as_array().unwrap();
    assert_eq!(arr.len(), 3, "one entry per seeded workspace");
    assert!(arr.iter().all(|e| e.get("project").is_some()));

    // cross_project keyword search filters across stores
    let res = tool
        .call(
            json!({"action": "search", "query": "beta-doc", "cross_project": true}),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    let arr = res.data.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0].get("project").and_then(|v| v.as_str()), Some("beta"));
    assert_eq!(
        arr[0].get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:beta:doc")
    );

    // cross_project freshness by path evaluates against the owning root
    let res = tool
        .call(
            json!({"action": "status", "path": "docs/b.md", "cross_project": true}),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(
        res.data.get("is_fresh").and_then(|v| v.as_bool()),
        Some(true)
    );

    // project-scoped list routes to exactly one store
    let res = tool
        .call(json!({"action": "list", "project": "alpha"}), &ctx, &prog)
        .await
        .unwrap();
    assert!(!res.is_error);
    let arr = res.data.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(
        arr[0].get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:alpha:doc")
    );

    // Unknown project slugs fail with an actionable error
    let res = tool
        .call(json!({"action": "list", "project": "nope"}), &ctx, &prog)
        .await;
    assert!(res.is_err());
}

#[tokio::test]
async fn test_catalog_tool_cross_project_get_by_path_labels_project() {
    let temp = tempfile::tempdir().unwrap();
    let (local_store, local_root, _alpha, beta) = cross_project_fixture(temp.path()).await;

    let tool = CatalogTool::new(local_store);
    let mut ctx = make_test_context();
    ctx.cwd = local_root.clone();
    let prog = NoopProgress;

    let res = tool
        .call(
            json!({"action": "get", "path": "docs/b.md", "cross_project": true}),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(
        res.data.get("project").and_then(|v| v.as_str()),
        Some("beta")
    );
    assert_eq!(
        res.data.get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:beta:doc")
    );
    assert_eq!(beta.file_name().and_then(|n| n.to_str()), Some("beta"));
}

/// Build a CAS-style entry the way the Phase-1 (#209) registration path
/// stamps it: the sha marker + origin ride `metadata`, agent/team ride
/// `provenance` (mirrors cas_return / cas_publish registration).
fn cas_sha_entry(urn: &str, name: &str, rel: &str, sha: &str, agent: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: PathBuf::from(rel),
        content_hash: sha.to_string(),
        size_bytes: 64,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance {
            project_slug: "proj".to_string(),
            agent_id: Some(agent.to_string()),
            team_id: Some("team-1".to_string()),
            ..Default::default()
        },
        metadata: json!({
            "content_sha256": sha,
            "origin_node": "urn:kervan:node:peer-9",
            "perspective": "landing",
        }),
    }
}

/// #223 acceptance 1: a CAS deliverable registered through the Phase-1
/// fixture is resolvable at the TOOL level by `content_sha256`, returning
/// the full identity: urn, path, origin node, agent, perspective.
#[tokio::test]
async fn catalogtool_content_sha256_query_returns_registered_entry() {
    let temp = tempfile::tempdir().unwrap();
    let catalog_path = temp.path().join("catalog.jsonl");
    let sha = IndexEntry::compute_sha256(b"content-addressed bytes");

    let store = Arc::new(CatalogStore::open(&catalog_path).await.unwrap());
    store
        .insert(cas_sha_entry(
            "urn:kervan:artifact:proj:sha-1",
            "Pinned Report",
            "out/pinned.md",
            &sha,
            "agent-7",
        ))
        .await
        .unwrap();
    store
        .insert(cas_sha_entry(
            "urn:kervan:artifact:proj:plain",
            "Plain Report",
            "out/plain.md",
            &IndexEntry::compute_sha256(b"mutable bytes"),
            "agent-8",
        ))
        .await
        .unwrap();

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    let res = tool
        .call(
            json!({ "action": "search", "content_sha256": sha }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    let arr = res.data.as_array().expect("search returns an entry array");
    assert_eq!(arr.len(), 1, "exactly the sha-pinned entry matches");
    let hit = &arr[0];
    assert_eq!(
        hit.get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:proj:sha-1")
    );
    assert_eq!(
        hit.get("relative_path").and_then(|v| v.as_str()),
        Some("out/pinned.md")
    );
    assert_eq!(
        hit.pointer("/metadata/origin_node")
            .and_then(|v| v.as_str()),
        Some("urn:kervan:node:peer-9")
    );
    assert_eq!(
        hit.pointer("/metadata/perspective")
            .and_then(|v| v.as_str()),
        Some("landing")
    );
    assert_eq!(
        hit.pointer("/provenance/agent_id").and_then(|v| v.as_str()),
        Some("agent-7")
    );
}

/// #223 acceptance 2 (negative pin): with the parameter ABSENT the query
/// keeps today's semantics — no sha filtering is applied, keyword results
/// come back exactly as before.
#[tokio::test]
async fn catalogtool_without_sha_unchanged_results() {
    let store = Arc::new(CatalogStore::new_in_memory());
    let sha = IndexEntry::compute_sha256(b"content-addressed bytes");
    store
        .insert(cas_sha_entry(
            "urn:kervan:artifact:proj:sha-1",
            "Pinned Report",
            "out/pinned.md",
            &sha,
            "agent-7",
        ))
        .await
        .unwrap();
    store
        .insert(cas_sha_entry(
            "urn:kervan:artifact:proj:plain",
            "Plain Report",
            "out/plain.md",
            &IndexEntry::compute_sha256(b"mutable bytes"),
            "agent-8",
        ))
        .await
        .unwrap();

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    let res = tool
        .call(
            json!({ "action": "search", "query": "Report" }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert!(!res.is_error);
    let arr = res.data.as_array().unwrap();
    assert_eq!(
        arr.len(),
        2,
        "without content_sha256 both entries match — no implicit sha filter"
    );

    // With the parameter present the filter applies (contrast pin).
    let res = tool
        .call(
            json!({ "action": "search", "query": "Report", "content_sha256": sha }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    let arr = res.data.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(
        arr[0].get("urn").and_then(|v| v.as_str()),
        Some("urn:kervan:artifact:proj:sha-1")
    );
}

/// #223 acceptance 3 (mirrors the #220 `schema_exposes_deliverables_contract`
/// pin): the CatalogTool schema must EXPOSE `content_sha256` — required to
/// appear with its exact-match semantics, and required to stay OPTIONAL
/// (absent = current behavior).
#[tokio::test]
async fn catalogtool_schema_exposes_content_sha256_query() {
    let schema = CatalogTool::new(Arc::new(CatalogStore::new_in_memory())).input_schema();
    let props = schema.properties.expect("schema must declare properties");
    let sha_prop = props
        .get("content_sha256")
        .expect("CatalogTool schema must expose 'content_sha256'");
    assert_eq!(
        sha_prop["type"], "string",
        "the sha filter is a hex digest string"
    );
    let desc = sha_prop["description"].as_str().unwrap_or_default();
    assert!(
        desc.contains("EXACT-MATCH"),
        "the identity-lookup semantics must stay documented: {desc}"
    );
    assert!(
        desc.contains("CAS deliverables manifest"),
        "the acquisition path (CAS manifest) must stay documented: {desc}"
    );
    // Locked the other way: the field is additive and optional — making
    // it required would break every existing caller.
    let required = schema.required.as_deref().unwrap_or(&[]);
    assert!(
        !required.iter().any(|r| r == "content_sha256"),
        "content_sha256 must stay optional"
    );
}

/// #223 acceptance 4: the tool-layer contract is the library's — an
/// exact match on the full digest. A one-byte-different sha and a bare
/// prefix both return nothing; fuzzy/prefix behavior is never invented.
#[tokio::test]
async fn catalogtool_sha_query_is_exact_match_no_fuzzy() {
    let store = Arc::new(CatalogStore::new_in_memory());
    let sha = IndexEntry::compute_sha256(b"content-addressed bytes");
    store
        .insert(cas_sha_entry(
            "urn:kervan:artifact:proj:sha-1",
            "Pinned Report",
            "out/pinned.md",
            &sha,
            "agent-7",
        ))
        .await
        .unwrap();

    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    // Flip exactly one hex digit of the true digest.
    let wrong_sha: String = sha
        .chars()
        .enumerate()
        .map(|(i, c)| {
            if i == 0 {
                if c == '0' {
                    '1'
                } else {
                    '0'
                }
            } else {
                c
            }
        })
        .collect();
    assert_ne!(wrong_sha, sha);

    for bad in [wrong_sha, sha[..63].to_string()] {
        let res = tool
            .call(
                json!({ "action": "search", "content_sha256": bad }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        let arr = res.data.as_array().unwrap();
        assert!(
            arr.is_empty(),
            "sha {bad:?} must not match — no fuzzy or prefix behavior"
        );
    }
}
/// #1194: the schema's "default 20, max 200" is a real bound on every
/// list path — no unbounded bare list and no zero-as-no-truncation.
#[test]
fn list_limit_default_and_clamp() {
    assert_eq!(list_limit(&json!({})), 20);
    assert_eq!(list_limit(&json!({ "action": "list" })), 20);
    assert_eq!(list_limit(&json!({ "limit": 7 })), 7);
    assert_eq!(list_limit(&json!({ "limit": 0 })), 0);
    assert_eq!(list_limit(&json!({ "limit": u64::MAX })), 200);
}

#[tokio::test]
async fn local_list_applies_default_and_supplied_limit() {
    let store = Arc::new(CatalogStore::new_in_memory());
    for i in 0..25 {
        store
            .insert(IndexEntry {
                urn: format!("urn:kervan:artifact:proj:item-{i:03}"),
                name: format!("item-{i:03}"),
                relative_path: std::path::PathBuf::from(format!("docs/{i:03}.md")),
                category: IndexCategory::Artifact,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                content_hash: String::new(),
                size_bytes: 0,
                provenance: Provenance::default(),
                metadata: json!({}),
            })
            .await
            .unwrap();
    }
    let tool = CatalogTool::new(store);
    let ctx = make_test_context();
    let prog = NoopProgress;

    let bare = tool
        .call(json!({ "action": "list" }), &ctx, &prog)
        .await
        .unwrap();
    assert_eq!(bare.data.as_array().unwrap().len(), 20);
    let limited = tool
        .call(json!({ "action": "list", "limit": 7 }), &ctx, &prog)
        .await
        .unwrap();
    assert_eq!(limited.data.as_array().unwrap().len(), 7);
    let huge = tool
        .call(json!({ "action": "list", "limit": u64::MAX }), &ctx, &prog)
        .await
        .unwrap();
    assert_eq!(huge.data.as_array().unwrap().len(), 25);
}

#[tokio::test]
async fn cross_project_list_applies_limit() {
    let temp = tempfile::tempdir().unwrap();
    let (local_store, local_root, _alpha, _beta) = cross_project_fixture(temp.path()).await;
    let tool = CatalogTool::new(local_store);
    let mut ctx = make_test_context();
    ctx.cwd = local_root;
    let prog = NoopProgress;

    let bare = tool
        .call(
            json!({ "action": "list", "cross_project": true }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert_eq!(bare.data.as_array().unwrap().len(), 3);
    let limited = tool
        .call(
            json!({ "action": "list", "cross_project": true, "limit": 1 }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert_eq!(limited.data.as_array().unwrap().len(), 1);
    let huge = tool
        .call(
            json!({ "action": "list", "cross_project": true, "limit": u64::MAX }),
            &ctx,
            &prog,
        )
        .await
        .unwrap();
    assert_eq!(huge.data.as_array().unwrap().len(), 3);
}
