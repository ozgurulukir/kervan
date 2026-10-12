// Hermetic Integration Tests for Plan 23E:
// Content-Addressed Deliverable Transfer & Extraction-Guarded Federated Omni-Search
//
// Invariants:
// 1. Deliverables are streamed and validated against SHA-256 digests.
// 2. Corrupted chunks fail closed and temporary files are purged.
// 3. Project tenant isolation prevents unauthorized asset access and query exfiltration.
// 4. Secret scrubbing redacts credentials from outbound federated search snippets.
// 5. Heterogeneous search rankings across nodes are normalized and fused via RRF.

use baoclaw_core::engine::memory::MemoryStore;
use baoclaw_core::mesh::cas::{CasError, CasStore, FetchArtifactRequest};
use baoclaw_core::mesh::identity::NodeIdentity;
use baoclaw_core::mesh::peers::{MeshPeer, TrustTier};
use baoclaw_core::mesh::search::{
    merge_with_rrf, FederatedSearchDispatcher, FederatedSearchHandler, FederatedSearchRequest,
    FederatedSearchResponse, FederatedSearchScatter, UnifiedSearchResultItem,
};
use baoclaw_core::tools::builtins::unified_search_types::UnifiedSearchHit;
use baoclaw_core::tools::builtins::UnifiedSearchTool;
use baoclaw_core::tools::trait_def::{ExecutionLocality, ProgressSender, Tool, ToolContext};
use sha2::{Digest, Sha256};
use std::fs;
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

#[test]
fn test_cas_chunked_transfer_and_integrity_verification() {
    let temp = tempdir().expect("tempdir");
    let cas_store = CasStore::new_in(temp.path().join("cache"));
    cas_store.ensure_cache_dir().expect("ensure cache dir");

    // 1. Create a 600 KB file (exceeds single 256 KB chunk limit, exercises multi-chunk streaming)
    let source_file = temp.path().join("test_artifact.bin");
    let mut payload = vec![0u8; 600 * 1024];
    for (i, byte) in payload.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }
    fs::write(&source_file, &payload).expect("write source file");

    let expected_hash = format!("{:x}", Sha256::digest(&payload));
    let urn = "urn:baoclaw:artifact:core:test-artifact";

    // 2. Read into chunks
    let (chunks, computed_hash) =
        CasStore::read_file_to_chunks(&source_file, urn, 0).expect("read chunks");
    assert_eq!(computed_hash, expected_hash);
    assert!(chunks.len() >= 3); // 256 KB + 256 KB + 88 KB = 3 chunks

    // 3. Ingest chunks on receiving side
    let mut receiver = cas_store
        .create_receiver(urn, &expected_hash)
        .expect("create receiver");

    let mut committed_path = None;
    for chunk in &chunks {
        if let Some(path) = receiver.write_chunk(chunk).expect("write chunk") {
            committed_path = Some(path);
        }
    }

    let final_path = committed_path.expect("must commit on last chunk");
    assert_eq!(final_path, cas_store.cache_dir().join(&expected_hash));
    assert!(final_path.is_file());

    // 4. Verify byte-for-byte fidelity
    let read_back = fs::read(&final_path).expect("read cached file");
    assert_eq!(read_back, payload);
    assert!(cas_store.has_cached(&expected_hash));
}

#[test]
fn test_cas_tampering_detection_and_fail_closed_purge() {
    let temp = tempdir().expect("tempdir");
    let cas_store = CasStore::new_in(temp.path().join("cache"));
    cas_store.ensure_cache_dir().expect("ensure cache dir");

    let payload = b"critical system instructions without corruption";
    let expected_hash = format!("{:x}", Sha256::digest(payload));
    let urn = "urn:baoclaw:artifact:core:tamper-test";

    let source_file = temp.path().join("source.txt");
    fs::write(&source_file, payload).expect("write source");

    let (mut chunks, _) = CasStore::read_file_to_chunks(&source_file, urn, 0).expect("read chunks");
    assert_eq!(chunks.len(), 1);

    // Intentionally tamper with base64 chunk payload
    let mut bad_data = payload.to_vec();
    bad_data[5] = b'X'; // Flip byte
    chunks[0].data_base64 =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bad_data);

    let mut receiver = cas_store
        .create_receiver(urn, &expected_hash)
        .expect("create receiver");
    let result = receiver.write_chunk(&chunks[0]);

    match result {
        Err(CasError::ChecksumMismatch { expected, computed }) => {
            assert_eq!(expected, expected_hash);
            assert_ne!(computed, expected_hash);
        }
        other => panic!("Expected ChecksumMismatch error, got {:?}", other),
    }

    // Verify fail-closed behavior: file must NOT exist in cache
    assert!(!cas_store.has_cached(&expected_hash));
}

#[test]
fn test_cas_tenant_boundary_authorization() {
    let temp = tempdir().expect("tempdir");
    let cas_store = CasStore::new_in(temp.path().join("cache"));
    cas_store.ensure_cache_dir().expect("ensure cache dir");

    let source_file = temp.path().join("doc.txt");
    fs::write(&source_file, b"public documentation content").expect("write doc");
    let hash = format!("{:x}", Sha256::digest(b"public documentation content"));

    let peer_public_only = create_test_peer("peer-worker", vec!["project-public"]);

    // Attempt 1: Fetch artifact belonging to unauthorized project
    let req_secret = FetchArtifactRequest {
        urn: "urn:baoclaw:artifact:project-secret:confidential-ad".to_string(),
        expected_sha256: hash.clone(),
        start_offset: 0,
    };
    let err = cas_store.serve_artifact_request(&req_secret, &peer_public_only, |_| {
        Some(source_file.clone())
    });
    assert!(matches!(err, Err(CasError::UnauthorizedProject(proj)) if proj == "project-secret"));

    // Attempt 2: Fetch artifact belonging to authorized project
    let req_public = FetchArtifactRequest {
        urn: "urn:baoclaw:artifact:project-public:open-manual".to_string(),
        expected_sha256: hash.clone(),
        start_offset: 0,
    };
    let ok = cas_store.serve_artifact_request(&req_public, &peer_public_only, |_| {
        Some(source_file.clone())
    });
    assert!(ok.is_ok());
    assert_eq!(ok.unwrap().len(), 1);
}

#[test]
fn test_federated_search_tenant_isolation_and_secret_scrubbing() {
    let server_id = NodeIdentity::generate(Some("remote-gpu-01".to_string()));
    let handler = FederatedSearchHandler::new(server_id.clone());

    let peer = create_test_peer("requester", vec!["project-alpha"]);

    let raw_candidates = vec![
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:decision:project-alpha:use-rust".to_string(),
            title: "Decision on Rust Engine (API Token: sk-proj1234567890abcdef1234567890)"
                .to_string(),
            summary: "Use Bearer secret-token-xyz1234567890abcdef for internal mesh sync."
                .to_string(),
            score: 0.95,
            category: "decision".to_string(),
            project: "project-alpha".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
        },
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:artifact:project-secret:private-keys".to_string(),
            title: "Private SSH Keys".to_string(),
            summary: "Top secret keys for project-secret infrastructure.".to_string(),
            score: 0.99,
            category: "artifact".to_string(),
            project: "project-secret".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
        },
    ];

    let req = FederatedSearchRequest {
        query: "token sync".to_string(),
        categories: vec!["all".to_string()],
        top_k: 10,
        project_filter: None,
    };

    let response = handler.handle_query(&req, &peer, |_| raw_candidates);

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
}

#[test]
fn test_reciprocal_rank_fusion_across_nodes() {
    // Simulate search results returned from 3 separate nodes
    let node_a_results = vec![
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:decision:core:rfc-01".to_string(),
            title: "RFC 01 Architecture".to_string(),
            summary: "Core architecture design".to_string(),
            score: 0.9,
            category: "decision".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
        },
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:artifact:core:shared-lib".to_string(),
            title: "Shared Library".to_string(),
            summary: "Common utilities".to_string(),
            score: 0.8,
            category: "artifact".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Local,
            owner_pubkey_fingerprint: None,
        },
    ];

    let node_b_results = vec![
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:artifact:core:shared-lib".to_string(), // Appears on Node B as rank 1!
            title: "Shared Library".to_string(),
            summary: "Common utilities on Node B".to_string(),
            score: 0.95,
            category: "artifact".to_string(),
            project: "core".to_string(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:baoclaw:node:node-b".to_string(),
                node_alias: "worker-b".to_string(),
                owner_pubkey_hex: "bbb".to_string(),
            },
            owner_pubkey_fingerprint: Some("bbb".to_string()),
        },
        UnifiedSearchResultItem {
            urn: "urn:baoclaw:decision:gpu:cuda-alloc".to_string(),
            title: "CUDA Pool Allocation".to_string(),
            summary: "GPU memory layout".to_string(),
            score: 0.7,
            category: "decision".to_string(),
            project: "gpu".to_string(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:baoclaw:node:node-b".to_string(),
                node_alias: "worker-b".to_string(),
                owner_pubkey_hex: "bbb".to_string(),
            },
            owner_pubkey_fingerprint: Some("bbb".to_string()),
        },
    ];

    let fused = merge_with_rrf(vec![node_a_results, node_b_results], 10);

    assert_eq!(fused.len(), 3);
    // "shared-lib" ranked #2 on Node A and #1 on Node B:
    // RRF score = 1/(60+2) + 1/(60+1) = 0.016129 + 0.016393 = 0.032522
    // "rfc-01" ranked #1 on Node A: 1/(60+1) = 0.016393
    // "cuda-alloc" ranked #2 on Node B: 1/(60+2) = 0.016129
    assert_eq!(fused[0].urn, "urn:baoclaw:artifact:core:shared-lib");
    assert_eq!(fused[1].urn, "urn:baoclaw:decision:core:rfc-01");
    assert_eq!(fused[2].urn, "urn:baoclaw:decision:gpu:cuda-alloc");
    assert!(fused[0].score > fused[1].score);
}

struct MockSearchDispatcher {
    response: FederatedSearchResponse,
}

#[async_trait::async_trait]
impl FederatedSearchDispatcher for MockSearchDispatcher {
    async fn dispatch_search(
        &self,
        _target_node_urn: &str,
        _request: &FederatedSearchRequest,
    ) -> Result<FederatedSearchResponse, std::io::Error> {
        Ok(self.response.clone())
    }
}

struct NoopProg;
#[async_trait::async_trait]
impl ProgressSender for NoopProg {
    async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
}

#[tokio::test]
async fn test_unified_search_tool_with_mesh_scope_and_attribution_badges() {
    let temp = tempdir().expect("tempdir");
    let mem_path = temp.path().join("memory.jsonl");
    let memory_store = Arc::new(MemoryStore::load_with_path(mem_path));

    let local_id = NodeIdentity::generate(Some("local-workstation".to_string()));
    let scatter = Arc::new(FederatedSearchScatter::new(local_id));

    // Register a mock remote peer returning a remote result
    let mock_resp = FederatedSearchResponse {
        peer_node_id: "remote-node-id".to_string(),
        peer_alias: "gpu-server-01".to_string(),
        results: vec![UnifiedSearchResultItem {
            urn: "urn:baoclaw:artifact:ai:onnx-runtime".to_string(),
            title: "ONNX Runtime Weights".to_string(),
            summary: "Compiled model deliverable".to_string(),
            score: 0.92,
            category: "artifact".to_string(),
            project: "ai-service".to_string(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:baoclaw:node:gpu-01".to_string(),
                node_alias: "gpu-server-01".to_string(),
                owner_pubkey_hex: "gpu01pubkey".to_string(),
            },
            owner_pubkey_fingerprint: Some("gpu01pubkey".to_string()),
        }],
        execution_ms: 12,
    };

    scatter
        .register_peer(
            "urn:baoclaw:node:gpu-01",
            Arc::new(MockSearchDispatcher {
                response: mock_resp,
            }),
        )
        .await;

    let tool = UnifiedSearchTool::new(memory_store, None, None).with_mesh_scatter(scatter);

    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let ctx = ToolContext {
        cwd: temp.path().to_path_buf(),
        model: "test-model".to_string(),
        abort_signal: Arc::new(abort_rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: ExecutionLocality::Local,
        caller_node_urn: None,
    };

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
    assert_eq!(hits[0].reference, "urn:baoclaw:artifact:ai:onnx-runtime");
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
}
