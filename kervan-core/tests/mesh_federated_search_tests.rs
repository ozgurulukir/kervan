// Hermetic Integration Tests for Plan 23E (issue #78 wire round):
// Extraction-Guarded Federated Omni-Search over Mesh Stream 0x08
//
// Invariants:
// 1. Project tenant isolation prevents query exfiltration to unauthorized peers.
// 2. Secret scrubbing redacts credentials from outbound federated search snippets.
// 3. Heterogeneous search rankings across nodes are normalized and fused via RRF.
// 4. An explicit mesh-scope search fails loud when the mesh leg cannot run —
//    never silently degrades to local-only results.
// 5. Scatter queries correlate peer responses by `request_id`.

use kervan_core::engine::memory::MemoryStore;
use kervan_core::mesh::identity::NodeIdentity;
use kervan_core::mesh::peers::{MeshPeer, TrustTier};
use kervan_core::mesh::search::{
    merge_with_rrf, FederatedSearchDispatcher, FederatedSearchHandler, FederatedSearchRequest,
    FederatedSearchResponse, FederatedSearchScatter, UnifiedSearchResultItem,
};
use kervan_core::tools::builtins::unified_search_types::UnifiedSearchHit;
use kervan_core::tools::builtins::UnifiedSearchTool;
use kervan_core::tools::trait_def::{ExecutionLocality, ProgressSender, Tool, ToolContext};
use std::sync::Arc;
use tempfile::tempdir;

fn create_test_peer(alias: &str, allowed_projects: Vec<&str>) -> MeshPeer {
    let id = NodeIdentity::generate(Some(alias.to_string()));
    MeshPeer {
        node_id: id.node_id,
        node_urn: id.node_urn,
        alias: id.alias,
        public_key_base64: id.public_key_base64,
        trust_tier: TrustTier::Worker,
        endpoints: vec!["127.0.0.1:9000".to_string()],
        first_seen_at: 1000,
        last_seen_at: 1000,
        pinned_at: 1000,
        allowed_projects: allowed_projects.into_iter().map(String::from).collect(),
        last_seen_seq: 0,
    }
}

fn candidate(project: &str, title: &str, summary: &str, score: f64) -> UnifiedSearchResultItem {
    UnifiedSearchResultItem {
        urn: format!("urn:kervan:decision:{project}:entry"),
        title: title.to_string(),
        summary: summary.to_string(),
        score,
        category: "decision".to_string(),
        project: project.to_string(),
        locality: ExecutionLocality::Local,
        owner_pubkey_fingerprint: None,
        min_viewer_tier: None,
    }
}

#[test]
fn test_federated_search_tenant_isolation_and_secret_scrubbing() {
    let server_id = NodeIdentity::generate(Some("remote-gpu-01".to_string()));
    let handler = FederatedSearchHandler::new(server_id.clone());

    let peer = create_test_peer("requester", vec!["project-alpha"]);

    let raw_candidates = vec![
        UnifiedSearchResultItem {
            urn: "urn:kervan:decision:project-alpha:use-rust".to_string(),
            title: "Decision on Rust Engine (API Token: sk-proj1234567890abcdef1234567890)"
                .to_string(),
            summary: "Use Bearer secret-token-xyz1234567890abcdef for internal mesh sync."
                .to_string(),
            score: 0.95,
            category: "decision".to_string(),
            project: "project-alpha".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
            min_viewer_tier: None,
        },
        UnifiedSearchResultItem {
            urn: "urn:kervan:artifact:project-secret:private-keys".to_string(),
            title: "Private SSH Keys".to_string(),
            summary: "Top secret keys for project-secret infrastructure.".to_string(),
            score: 0.99,
            category: "artifact".to_string(),
            project: "project-secret".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
            min_viewer_tier: None,
        },
    ];

    let req =
        FederatedSearchRequest::new("token sync".to_string(), vec!["all".to_string()], 10, None);

    let response = handler.answer_request(&req, &peer, raw_candidates);

    // Assert: Only project-alpha candidate is returned
    assert_eq!(response.results.len(), 1);
    let item = &response.results[0];
    assert_eq!(item.project, "project-alpha");

    // Assert: Secrets were scrubbed with ExtractionGuard
    assert!(
        !item.title.contains("sk-proj1234567890"),
        "API key must be scrubbed: {}",
        item.title
    );
    assert!(
        item.title.contains("[REDACTED_SECRET]"),
        "Title must contain [REDACTED_SECRET]"
    );
    assert!(
        !item.summary.contains("secret-token-xyz"),
        "Bearer token must be scrubbed"
    );
    assert!(
        item.summary.contains("[REDACTED_SECRET]"),
        "Summary must contain [REDACTED_SECRET]"
    );

    // Assert: Remote locality and provenance badges
    match &item.locality {
        ExecutionLocality::Remote {
            node_alias,
            node_urn,
            owner_pubkey_hex,
        } => {
            assert_eq!(node_alias, "remote-gpu-01");
            assert_eq!(node_urn, &server_id.node_urn);
            assert_eq!(owner_pubkey_hex, &server_id.node_id);
        }
        _ => panic!("Expected remote execution locality"),
    }

    // Assert: The response echoes the scatter correlation id
    assert_eq!(response.request_id, req.request_id);
}

#[test]
fn test_federated_search_project_filter_refuses_unauthorized_project() {
    let handler = FederatedSearchHandler::new(NodeIdentity::generate(Some("solo".to_string())));
    let peer = create_test_peer("requester", vec!["project-alpha"]);

    // Explicit project_filter for a project the peer cannot see: fail closed
    // with an empty result set instead of leaking any records.
    let req = FederatedSearchRequest::new(
        "anything".to_string(),
        vec!["all".to_string()],
        10,
        Some("project-secret".to_string()),
    );
    let response = handler.answer_request(
        &req,
        &peer,
        vec![candidate("project-secret", "leak", "leak", 0.9)],
    );
    assert!(
        response.results.is_empty(),
        "Unauthorized project_filter must return zero rows"
    );
}

#[test]
fn test_reciprocal_rank_fusion_across_nodes() {
    // Simulate search results returned from 3 separate nodes
    let node_a_results = vec![
        UnifiedSearchResultItem {
            urn: "urn:kervan:decision:core:rfc-01".to_string(),
            title: "RFC 01 Architecture".to_string(),
            summary: "Core architecture design".to_string(),
            score: 0.9,
            category: "decision".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
            min_viewer_tier: None,
        },
        UnifiedSearchResultItem {
            urn: "urn:kervan:artifact:core:shared-lib".to_string(),
            title: "Shared Library".to_string(),
            summary: "Common utilities".to_string(),
            score: 0.8,
            category: "artifact".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
            min_viewer_tier: None,
        },
    ];

    let node_b_results = vec![
        UnifiedSearchResultItem {
            urn: "urn:kervan:artifact:core:shared-lib".to_string(), // Appears on Node B as rank 1!
            title: "Shared Library".to_string(),
            summary: "Common utilities on Node B".to_string(),
            score: 0.95,
            category: "artifact".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:kervan:node:node-b".to_string(),
                node_alias: "worker-b".to_string(),
                owner_pubkey_hex: "bbb".to_string(),
            },
            owner_pubkey_fingerprint: Some("bbb".to_string()),
            min_viewer_tier: None,
        },
        UnifiedSearchResultItem {
            urn: "urn:kervan:decision:gpu:cuda-alloc".to_string(),
            title: "CUDA Pool Allocation".to_string(),
            summary: "GPU memory layout".to_string(),
            score: 0.7,
            category: "decision".to_string(),
            project: "gpu".to_string(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:kervan:node:node-b".to_string(),
                node_alias: "worker-b".to_string(),
                owner_pubkey_hex: "bbb".to_string(),
            },
            owner_pubkey_fingerprint: Some("bbb".to_string()),
            min_viewer_tier: None,
        },
    ];

    let fused = merge_with_rrf(vec![node_a_results, node_b_results], 10);

    assert_eq!(fused.len(), 3);
    // "shared-lib" ranked #2 on Node A and #1 on Node B:
    // RRF score = 1/(60+2) + 1/(60+1) = 0.016129 + 0.016393 = 0.032522
    // "rfc-01" ranked #1 on Node A: 1/(60+1) = 0.016393
    // "cuda-alloc" ranked #2 on Node B: 1/(60+2) = 0.016129
    assert_eq!(fused[0].urn, "urn:kervan:artifact:core:shared-lib");
    assert_eq!(fused[1].urn, "urn:kervan:decision:core:rfc-01");
    assert_eq!(fused[2].urn, "urn:kervan:decision:gpu:cuda-alloc");
    assert!(fused[0].score > fused[1].score);
}

/// Mock remote peer that echoes the scatter's correlation id.
struct MockSearchDispatcher;

#[async_trait::async_trait]
impl FederatedSearchDispatcher for MockSearchDispatcher {
    async fn dispatch_search(
        &self,
        _target_node_urn: &str,
        request: &FederatedSearchRequest,
    ) -> Result<FederatedSearchResponse, std::io::Error> {
        Ok(FederatedSearchResponse {
            request_id: request.request_id.clone(),
            peer_node_id: "remote-node-id".to_string(),
            peer_alias: "gpu-server-01".to_string(),
            results: vec![UnifiedSearchResultItem {
                urn: "urn:kervan:artifact:ai:onnx-runtime".to_string(),
                title: "ONNX Runtime Weights".to_string(),
                summary: "Compiled model deliverable".to_string(),
                score: 0.92,
                category: "artifact".to_string(),
                project: "ai-service".to_string(),
                locality: ExecutionLocality::Remote {
                    node_urn: "urn:kervan:node:gpu-01".to_string(),
                    node_alias: "gpu-server-01".to_string(),
                    owner_pubkey_hex: "gpu01pubkey".to_string(),
                },
                owner_pubkey_fingerprint: Some("gpu01pubkey".to_string()),
                min_viewer_tier: None,
            }],
            execution_ms: 12,
        })
    }
}

struct NoopProg;
#[async_trait::async_trait]
impl ProgressSender for NoopProg {
    async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
}

fn tool_context(cwd: std::path::PathBuf) -> ToolContext {
    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd,
        model: "test-model".to_string(),
        abort_signal: Arc::new(abort_rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: ExecutionLocality::Local,
        caller_node_urn: None,
    }
}

#[tokio::test]
async fn test_unified_search_tool_with_mesh_scope_and_attribution_badges() {
    let temp = tempdir().expect("tempdir");
    let mem_path = temp.path().join("memory.jsonl");
    let memory_store = Arc::new(MemoryStore::load_with_path(mem_path));

    let local_id = NodeIdentity::generate(Some("local-workstation".to_string()));
    let scatter = Arc::new(FederatedSearchScatter::new(local_id));

    // Register a mock remote peer returning a remote result
    scatter
        .register_peer("urn:kervan:node:gpu-01", Arc::new(MockSearchDispatcher))
        .await;

    let tool = UnifiedSearchTool::new(memory_store, None, None).with_mesh_scatter(scatter);
    let ctx = tool_context(temp.path().to_path_buf());

    // Call tool with scope: "mesh"
    let input = serde_json::json!({
        "query": "onnx weights",
        "scope": "mesh",
        "limit": 5,
    });

    let res = tool.call(input, &ctx, &NoopProg).await.expect("tool call");
    assert!(!res.is_error);

    let hits: Vec<UnifiedSearchHit> =
        serde_json::from_value(res.data.get("results").cloned().expect("results array"))
            .expect("deserialize hits");

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].reference, "urn:kervan:artifact:ai:onnx-runtime");
    assert!(matches!(
        hits[0].locality,
        ExecutionLocality::Remote { ref node_alias, .. } if node_alias == "gpu-server-01"
    ));

    // Verify summary formatting contains locality badge
    let summary = res
        .data
        .get("summary")
        .and_then(|s| s.as_str())
        .expect("summary string");
    assert!(summary.contains("[Locality: Remote @ gpu-server-01]"));

    // Mesh leg reports its peer response accounting
    let mesh_status = res
        .data
        .get("mesh_status")
        .and_then(|s| s.as_str())
        .expect("mesh_status string");
    assert_eq!(mesh_status, "ok: 1 of 1 connected mesh peers responded");
}

#[tokio::test]
async fn test_mesh_scope_fails_loud_when_mesh_disabled() {
    let temp = tempdir().expect("tempdir");
    let memory_store = Arc::new(MemoryStore::load_with_path(
        temp.path().join("memory.jsonl"),
    ));

    // No scatter attached: mesh is disabled on this node.
    let tool = UnifiedSearchTool::new(memory_store, None, None);
    let ctx = tool_context(temp.path().to_path_buf());

    let res = tool
        .call(
            serde_json::json!({"query": "anything", "scope": "mesh"}),
            &ctx,
            &NoopProg,
        )
        .await;
    let err = res.expect_err("scope 'mesh' without a scatter must fail loud");
    assert!(err.to_string().contains("fleet mesh is disabled"));

    // mesh_scope "mesh" fails just like scope "mesh"
    let res = tool
        .call(
            serde_json::json!({"query": "anything", "mesh_scope": "mesh"}),
            &ctx,
            &NoopProg,
        )
        .await;
    assert!(res.is_err(), "mesh_scope 'mesh' must fail loud too");
}

#[tokio::test]
async fn test_mesh_scope_fails_loud_with_zero_connected_peers() {
    let temp = tempdir().expect("tempdir");
    let memory_store = Arc::new(MemoryStore::load_with_path(
        temp.path().join("memory.jsonl"),
    ));

    let local_id = NodeIdentity::generate(Some("lonely-node".to_string()));
    let tool = UnifiedSearchTool::new(memory_store, None, None)
        .with_mesh_scatter(Arc::new(FederatedSearchScatter::new(local_id)));
    let ctx = tool_context(temp.path().to_path_buf());

    let res = tool
        .call(
            serde_json::json!({"query": "anything", "scope": "mesh"}),
            &ctx,
            &NoopProg,
        )
        .await;
    let err = res.expect_err("scope 'mesh' with zero peers must fail loud");
    assert!(err
        .to_string()
        .contains("no mesh peers are currently connected"));
}

#[tokio::test]
async fn test_fused_mesh_scope_reports_degradation_instead_of_silence() {
    let temp = tempdir().expect("tempdir");
    let memory_store = Arc::new(MemoryStore::load_with_path(
        temp.path().join("memory.jsonl"),
    ));

    // mesh_scope "all" without a scatter: local results still serve the
    // query, but the degradation must be explicit in the payload.
    let tool = UnifiedSearchTool::new(memory_store, None, None);
    let ctx = tool_context(temp.path().to_path_buf());

    let res = tool
        .call(
            serde_json::json!({"query": "anything", "mesh_scope": "all"}),
            &ctx,
            &NoopProg,
        )
        .await
        .expect("fused scope falls back to local");
    assert!(!res.is_error);
    let mesh_status = res
        .data
        .get("mesh_status")
        .and_then(|s| s.as_str())
        .expect("mesh_status string");
    assert!(mesh_status.contains("mesh_unavailable"));
}

// ---------------------------------------------------------------------------
// Cross-host wire test: two in-process mesh servers exchange a federated
// search over Stream 0x08 through the production scatter/router pair — real
// TCP, Noise XX, framing, request-id correlation, tenant filtering, and
// secret scrubbing. Local search is a canned seam; everything else is the
// production path.
// ---------------------------------------------------------------------------

use kervan_core::mesh::router::LocalFederatedSearch;
use kervan_core::mesh::{MeshStreamRouter, MeshTransportServer, PeerRegistry, WireScrubber};

fn pin_record(
    registry: &mut PeerRegistry,
    peer: &NodeIdentity,
    endpoint: Option<String>,
    allowed_projects: Vec<String>,
) {
    let record = MeshPeer {
        node_id: peer.node_id.clone(),
        node_urn: peer.node_urn.clone(),
        alias: peer.alias.clone(),
        public_key_base64: peer.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: endpoint.into_iter().collect(),
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects,
        last_seen_seq: 0,
    };
    registry.pin_peer(record).unwrap();
}

#[tokio::test]
async fn test_federated_search_end_to_end_over_stream_0x08() {
    use kervan_core::config::MeshConfig;
    use kervan_core::tools::builtins::remote_proxy::MetaToolRpcRequest;
    use std::time::Duration;
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    let caller_id = NodeIdentity::generate(Some("search-caller".to_string()));
    let executor_id = NodeIdentity::generate(Some("search-executor".to_string()));

    // Executor node: pins the caller with project-alpha grants BEFORE its
    // server starts, and serves Stream 0x08 queries from a canned local leg.
    let dir_e = TempDir::new().unwrap();
    let mut reg_e = PeerRegistry::load_or_create(dir_e.path().join("peers.json")).unwrap();
    pin_record(
        &mut reg_e,
        &caller_id,
        None,
        vec!["project-alpha".to_string()],
    );
    let router_e = MeshStreamRouter::new(
        executor_id.clone(),
        Arc::new(RwLock::new(reg_e.clone())),
        None,
        None,
    );
    let executor_scatter = Arc::new(FederatedSearchScatter::new(executor_id.clone()));
    let handler_e = Arc::new(FederatedSearchHandler::new(executor_id.clone()));
    let local_e: LocalFederatedSearch = Arc::new(|_req| {
        Box::pin(async {
            vec![UnifiedSearchResultItem {
                urn: "urn:kervan:decision:project-alpha:deploy-runbook".to_string(),
                title: "Deploy runbook".to_string(),
                summary: "Rolling deploy procedure for project-alpha".to_string(),
                score: 0.88,
                category: "decision".to_string(),
                project: "project-alpha".to_string(),
                locality: ExecutionLocality::Local,
                owner_pubkey_fingerprint: None,
                min_viewer_tier: None,
            }]
        })
    });
    router_e
        .set_search_leg(handler_e, Arc::clone(&executor_scatter), local_e)
        .await;
    let server_e = MeshTransportServer::start(
        executor_id.clone(),
        reg_e,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        Arc::new(WireScrubber::new(&[])),
    )
    .await
    .unwrap();
    server_e.set_stream_router(router_e.clone()).await;

    // Caller node: pins the executor with its live endpoint.
    let dir_c = TempDir::new().unwrap();
    let mut reg_c = PeerRegistry::load_or_create(dir_c.path().join("peers.json")).unwrap();
    pin_record(
        &mut reg_c,
        &executor_id,
        Some(server_e.local_addr.to_string()),
        vec![],
    );
    let router_c = MeshStreamRouter::new(
        caller_id.clone(),
        Arc::new(RwLock::new(reg_c.clone())),
        None,
        None,
    );
    let caller_scatter = Arc::new(FederatedSearchScatter::new(caller_id.clone()));
    let handler_c = Arc::new(FederatedSearchHandler::new(caller_id.clone()));
    let local_c: LocalFederatedSearch = Arc::new(|_req| Box::pin(async { Vec::new() }));
    router_c
        .set_search_leg(handler_c, Arc::clone(&caller_scatter), local_c)
        .await;
    let server_c = MeshTransportServer::start(
        caller_id.clone(),
        reg_c,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        Arc::new(WireScrubber::new(&[])),
    )
    .await
    .unwrap();
    server_c.set_stream_router(router_c.clone()).await;

    // Trigger the first outbound dial (mirrors discovery auto-connect): the
    // executor attaches to the caller's router, and ensure_connection
    // registers the executor into the caller's own scatter. The probe itself
    // is answered with an attested error (no worker sandbox) and ignored.
    let probe = MetaToolRpcRequest {
        call_id: "probe-dial-1".to_string(),
        tool_name: "noop".to_string(),
        input: serde_json::json!({}),
        caller_node_urn: caller_id.node_urn.clone(),
        locality: ExecutionLocality::Local,
        timestamp: 0,
    };
    let _ = router_c
        .call_tool(&executor_id.node_urn, probe, Duration::from_secs(10))
        .await;

    // Scatter membership is symmetric across the live connection.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !caller_scatter
        .list_peers()
        .await
        .contains(&executor_id.node_id)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "executor never joined the caller's federated scatter"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // UnifiedSearchTool --mesh scatters over the wire and fuses the result.
    let temp = TempDir::new().unwrap();
    let memory_store = Arc::new(MemoryStore::load_with_path(
        temp.path().join("memory.jsonl"),
    ));
    let tool = UnifiedSearchTool::new(memory_store, None, None).with_mesh_scatter(caller_scatter);
    let ctx = tool_context(temp.path().to_path_buf());

    let res = tool
        .call(
            serde_json::json!({
                "query": "deploy runbook",
                "scope": "mesh",
                "cross_project": true,
                "limit": 5,
            }),
            &ctx,
            &NoopProg,
        )
        .await
        .expect("mesh search succeeds end-to-end");
    assert!(!res.is_error);

    let hits: Vec<UnifiedSearchHit> =
        serde_json::from_value(res.data.get("results").cloned().expect("results array"))
            .expect("deserialize hits");
    assert_eq!(hits.len(), 1, "executor decision must cross the wire");
    assert_eq!(
        hits[0].reference,
        "urn:kervan:decision:project-alpha:deploy-runbook"
    );
    assert_eq!(hits[0].project, "project-alpha");
    assert!(matches!(
        hits[0].locality,
        ExecutionLocality::Remote { ref node_alias, .. } if node_alias == "search-executor"
    ));

    let mesh_status = res
        .data
        .get("mesh_status")
        .and_then(|s| s.as_str())
        .expect("mesh_status string");
    assert_eq!(mesh_status, "ok: 1 of 1 connected mesh peers responded");
}

// ---- #208 W6: fleet tier gate on the artifact-level search surface ----

fn create_tiered_peer(alias: &str, tier: TrustTier) -> MeshPeer {
    let mut peer = create_test_peer(alias, vec!["project-alpha"]);
    peer.trust_tier = tier;
    peer
}

fn stamped_candidate(
    project: &str,
    title: &str,
    min_viewer_tier: Option<&str>,
) -> UnifiedSearchResultItem {
    UnifiedSearchResultItem {
        urn: format!("urn:kervan:artifact:{project}:{}", title.to_lowercase()),
        title: title.to_string(),
        summary: "artifact summary".to_string(),
        score: 0.9,
        category: "artifact".to_string(),
        project: project.to_string(),
        locality: ExecutionLocality::Local,
        owner_pubkey_fingerprint: None,
        min_viewer_tier: min_viewer_tier.map(str::to_string),
    }
}

/// W6: a director-stamped (sensitive-tier) artifact is absent from a
/// lower-tier (worker) viewer's fleet search results, while the
/// unstamped origin-tagged artifact stays visible to both.
#[test]
fn test_w6_sensitive_item_absent_for_lower_tier_viewer() {
    let handler = FederatedSearchHandler::new(NodeIdentity::generate(Some("serving".to_string())));
    let peer = create_tiered_peer("worker-viewer", TrustTier::Worker);
    let req =
        FederatedSearchRequest::new("artifacts".to_string(), vec!["all".to_string()], 10, None);

    let response = handler.answer_request(
        &req,
        &peer,
        vec![
            stamped_candidate("project-alpha", "open-artifact", None),
            stamped_candidate("project-alpha", "board-minutes", Some("director")),
        ],
    );

    let titles: Vec<&str> = response.results.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["open-artifact"],
        "lower-tier viewer must not see the sensitive artifact"
    );
}

/// W6: a tier-authorized (director) viewer DOES see the sensitive
/// artifact, still tagged with its origin stamp.
#[test]
fn test_w6_sensitive_item_present_for_tier_authorized_viewer() {
    let handler = FederatedSearchHandler::new(NodeIdentity::generate(Some("serving".to_string())));
    let peer = create_tiered_peer("director-viewer", TrustTier::Director);
    let req =
        FederatedSearchRequest::new("artifacts".to_string(), vec!["all".to_string()], 10, None);

    let response = handler.answer_request(
        &req,
        &peer,
        vec![
            stamped_candidate("project-alpha", "open-artifact", None),
            stamped_candidate("project-alpha", "board-minutes", Some("director")),
        ],
    );

    let titles: Vec<&str> = response.results.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["open-artifact", "board-minutes"],
        "tier-authorized viewer sees both artifacts"
    );
}

/// W6: a malformed tier stamp fails closed — the artifact disappears for
/// every tier rather than defaulting open.
#[test]
fn test_w6_malformed_stamp_hides_item() {
    let handler = FederatedSearchHandler::new(NodeIdentity::generate(Some("serving".to_string())));
    let peer = create_tiered_peer("admin-viewer", TrustTier::Admin);
    let req =
        FederatedSearchRequest::new("artifacts".to_string(), vec!["all".to_string()], 10, None);

    let response = handler.answer_request(
        &req,
        &peer,
        vec![stamped_candidate(
            "project-alpha",
            "broken-stamp",
            Some("not-a-tier"),
        )],
    );
    assert!(
        response.results.is_empty(),
        "malformed stamp must fail closed even for admin"
    );
}

/// Review regression (#214): the tier gate runs UNCONDITIONALLY — the
/// quarantined Untrusted tier sees nothing, stamp or not. Before the fix
/// unstamped items skipped the gate entirely, leaving the Untrusted
/// defense-in-depth branch unreachable from this enforcement point.
#[test]
fn test_w6_untrusted_viewer_sees_nothing_even_unstamped() {
    let handler = FederatedSearchHandler::new(NodeIdentity::generate(Some("serving".to_string())));
    let peer = create_tiered_peer("quarantined", TrustTier::Untrusted);
    let req =
        FederatedSearchRequest::new("artifacts".to_string(), vec!["all".to_string()], 10, None);

    let response = handler.answer_request(
        &req,
        &peer,
        vec![
            stamped_candidate("project-alpha", "open-artifact", None),
            stamped_candidate("project-alpha", "board-minutes", Some("director")),
        ],
    );
    assert!(
        response.results.is_empty(),
        "Untrusted must see no fleet results, stamp or not"
    );
}

#[test]
fn test_answer_request_clamps_top_k_server_side() {
    use kervan_core::mesh::search::MAX_FEDERATED_SEARCH_TOP_K;
    let identity = NodeIdentity::generate(Some("serving-node".to_string()));
    let handler = FederatedSearchHandler::new(identity);
    let peer = create_test_peer("p", vec!["proj"]);
    let raw: Vec<UnifiedSearchResultItem> = (0..200)
        .map(|i| UnifiedSearchResultItem {
            urn: format!("urn:kervan:artifact:proj:{i}"),
            title: format!("item {i}"),
            summary: String::new(),
            score: 1.0,
            category: "artifact".into(),
            project: "proj".into(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
            min_viewer_tier: None,
        })
        .collect();
    let request = FederatedSearchRequest::new("q".to_string(), vec![], 10_000, None);
    let response = handler.answer_request(&request, &peer, raw);
    assert_eq!(response.results.len(), MAX_FEDERATED_SEARCH_TOP_K);
}
