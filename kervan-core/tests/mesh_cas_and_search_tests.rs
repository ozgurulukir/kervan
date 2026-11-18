// Hermetic Integration Tests for Plan 23E CAS deliverable transfer over
// Mesh Stream 0x06 (issue #114).
//
// Invariants:
// 1. Two nodes complete a SHA-256-verified chunked transfer over the live
//    Noise XX session multiplex (real TCP, framing, tenant check).
// 2. Bit-flipped chunks are rejected: the reassembled digest never matches the
//    expected SHA-256, the staging file is purged, and the cache stays empty.
// 3. Interrupted transfers resume from a partial staging file and still verify,
//    including a partial that already holds the complete artifact.
// 4. Oversize artifacts are refused before a single chunk leaves the sender.
// 5. Tenant boundaries fail closed: a peer not authorized for the project's
//    deliverable receives no bytes.

use kervan_core::config::MeshConfig;
use kervan_core::mesh::cas::{
    CasArtifactSource, CasServeHandler, CasStore, CAS_CHUNK_SIZE, CAS_MAX_TRANSFER_BYTES,
};
use kervan_core::mesh::identity::NodeIdentity;
use kervan_core::mesh::peers::{MeshPeer, TrustTier};
use kervan_core::mesh::{MeshStreamRouter, MeshTransportServer, PeerRegistry, WireScrubber};
use kervan_core::tools::builtins::remote_proxy::MetaToolRpcRequest;
use kervan_core::tools::trait_def::ExecutionLocality;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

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

/// Builds a canned artifact source that always returns the path of a
/// one-off temp file holding `bytes` (the serve handler now resolves to an
/// on-disk blob path that the router streams in bounded chunks).
fn canned_serve(bytes: Vec<u8>) -> (Arc<CasServeHandler>, TempDir) {
    let dir = TempDir::new().unwrap();
    let blob = dir.path().join("canned-blob.bin");
    std::fs::write(&blob, &bytes).unwrap();
    let source: CasArtifactSource = Arc::new(move |_urn, _sha, _allow_unattributed| {
        let blob = blob.clone();
        Box::pin(async move { Some(blob.clone()) })
    });
    (CasServeHandler::new(source), dir)
}

/// A connected caller/executor mesh pair with the CAS leg active on both nodes.
struct Pair {
    caller_router: Arc<MeshStreamRouter>,
    caller_store: Arc<CasStore>,
    executor_urn: String,
    _dirs: Vec<TempDir>,
}

async fn connected_pair(
    executor_serve: Vec<u8>,
    executor_max_bytes: usize,
    caller_allowed_projects: Vec<String>,
) -> Pair {
    let caller_id = NodeIdentity::generate(Some("cas-caller".to_string()));
    let executor_id = NodeIdentity::generate(Some("cas-executor".to_string()));

    // Executor node: pins the caller with the given tenant grants and serves
    // artifacts over Stream 0x06.
    let dir_e = TempDir::new().unwrap();
    let mut reg_e = PeerRegistry::load_or_create(dir_e.path().join("peers.json")).unwrap();
    pin_record(&mut reg_e, &caller_id, None, caller_allowed_projects);
    let store_e = Arc::new(CasStore::new(dir_e.path().join("cas")).unwrap());
    let router_e = MeshStreamRouter::new(
        executor_id.clone(),
        Arc::new(RwLock::new(reg_e.clone())),
        None,
        None,
    );
    let (serve_e, serve_dir_e) = canned_serve(executor_serve);
    router_e
        .set_cas_leg(store_e.clone(), serve_e, executor_max_bytes)
        .await;
    let server_e = MeshTransportServer::start(
        executor_id.clone(),
        reg_e,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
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
    let store_c = Arc::new(CasStore::new(dir_c.path().join("cas")).unwrap());
    let router_c = MeshStreamRouter::new(
        caller_id.clone(),
        Arc::new(RwLock::new(reg_c.clone())),
        None,
        None,
    );
    let (serve_c, serve_dir_c) = canned_serve(Vec::new());
    router_c
        .set_cas_leg(store_c.clone(), serve_c, CAS_MAX_TRANSFER_BYTES)
        .await;
    let server_c = MeshTransportServer::start(
        caller_id.clone(),
        reg_c,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
    )
    .await
    .unwrap();
    server_c.set_stream_router(router_c.clone()).await;

    // Settle the bidirectional connection (mirrors the federated-search E2E
    // pattern): the probe dial triggers the executor's attach of the caller,
    // confirming the executor→caller direction before any chunk is streamed.
    let probe = MetaToolRpcRequest {
        call_id: "cas-probe".to_string(),
        tool_name: "noop".to_string(),
        input: serde_json::json!({}),
        caller_node_urn: caller_id.node_urn.clone(),
        locality: ExecutionLocality::Local,
        timestamp: 0,
    };
    let _ = router_c
        .call_tool(&executor_id.node_urn, probe, Duration::from_secs(10))
        .await;

    Pair {
        caller_router: router_c,
        caller_store: store_c,
        executor_urn: executor_id.node_urn.clone(),
        _dirs: vec![dir_e, dir_c, serve_dir_e, serve_dir_c],
    }
}

const URN: &str = "urn:kervan:artifact:project-alpha:deliverable.bin";

#[tokio::test]
async fn test_cas_round_trip_two_nodes_hash_verified() {
    let artifact = vec![0x42u8; CAS_CHUNK_SIZE * 2 + 99];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    let result = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await;
    let path = result.expect("round-trip transfer succeeds");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(
        pair.caller_store.contains(&sha),
        "verified artifact cached by sha256"
    );
}

#[tokio::test]
async fn test_cas_corrupted_chunk_rejected() {
    let artifact = vec![0x42u8; CAS_CHUNK_SIZE * 2 + 99];
    let sha = sha_hex(&artifact);

    // Sender serves bytes with a single bit/byte flipped: the digest of the
    // delivered content will not match the requested SHA-256.
    let mut corrupt = artifact.clone();
    corrupt[0] ^= 0xFF;
    assert_ne!(sha_hex(&corrupt), sha);

    let pair = connected_pair(
        corrupt,
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("bit-flipped chunk must be rejected");
    assert!(
        err.to_string().contains("checksum mismatch"),
        "error should report checksum mismatch, got: {err}"
    );
    assert!(
        !pair.caller_store.contains(&sha),
        "rejected transfer must not be cached"
    );
}

#[tokio::test]
async fn test_cas_resume_partial_transfer() {
    let artifact = vec![0x07u8; CAS_CHUNK_SIZE * 3 + 5];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    // Simulate an interrupted transfer: seed a partial staging file with the
    // first chunk already in place.
    let partial = pair.caller_store.staging_path("resume-partial");
    std::fs::write(&partial, &artifact[..CAS_CHUNK_SIZE]).unwrap();
    assert_eq!(partial.metadata().unwrap().len(), CAS_CHUNK_SIZE as u64);

    let result = pair
        .caller_router
        .fetch_artifact_resume(
            &pair.executor_urn,
            URN,
            &sha,
            pair.caller_store.clone(),
            CAS_CHUNK_SIZE as u64,
            &partial,
        )
        .await;
    let path = result.expect("resumed transfer completes");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_resume_at_eof_finalizes_without_hanging() {
    let artifact = vec![0x11u8; CAS_CHUNK_SIZE * 2 + 3];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    // The partial already holds the complete artifact: the sender has no
    // chunk left to stream and must still send the final flag so the receiver
    // finalizes and verifies instead of waiting out the transfer timeout.
    let partial = pair.caller_store.staging_path("resume-at-eof");
    std::fs::write(&partial, &artifact).unwrap();

    let started = std::time::Instant::now();
    let result = pair
        .caller_router
        .fetch_artifact_resume(
            &pair.executor_urn,
            URN,
            &sha,
            pair.caller_store.clone(),
            artifact.len() as u64,
            &partial,
        )
        .await;
    let path = result.expect("resume-at-EOF completes with the final flag");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "no timeout wait"
    );
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_oversize_rejected() {
    // A small cap forces the sender to refuse before streaming.
    let cap: usize = 1024;
    let artifact = vec![0u8; 5000];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(artifact.clone(), cap, vec!["project-alpha".to_string()]).await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("oversize artifact must be refused");
    assert!(
        err.to_string().contains("exceeds CAS cap"),
        "error should report oversize, got: {err}"
    );
    assert!(!pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_unauthorized_project_rejected() {
    let artifact = vec![0x9au8; CAS_CHUNK_SIZE + 7];
    let sha = sha_hex(&artifact);

    // Executor pins the caller for a DIFFERENT project than the artifact's.
    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-other".to_string()],
    )
    .await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("unauthorized project must be refused");
    assert!(
        err.to_string().contains("not authorized"),
        "error should report tenant refusal, got: {err}"
    );
    assert!(!pair.caller_store.contains(&sha));
}

// ---------------------------------------------------------------------------
// Issue #447: serve-time tenant attribution — the digest alone never
// authorizes a serve; the request URN's project must corroborate the blob's
// recorded attribution.
// ---------------------------------------------------------------------------

/// A pair whose executor serves via `CasServeHandler::from_store`, with a
/// pre-seeded blob in the executor's store (optionally attributed to a
/// project) and a caller pinned with the given allowlist.
async fn attribution_pair(
    caller_allowed: Vec<String>,
    attribute_project: Option<&str>,
) -> (Pair, String, Vec<u8>) {
    let caller_id = NodeIdentity::generate(Some("attr-caller".to_string()));
    let executor_id = NodeIdentity::generate(Some("attr-executor".to_string()));

    let artifact = vec![0x5Eu8; CAS_CHUNK_SIZE + 11];
    let sha = sha_hex(&artifact);

    let dir_e = TempDir::new().unwrap();
    let mut reg_e = PeerRegistry::load_or_create(dir_e.path().join("peers.json")).unwrap();
    pin_record(&mut reg_e, &caller_id, None, caller_allowed.clone());
    let store_e = Arc::new(CasStore::new(dir_e.path().join("cas")).unwrap());
    store_e.write_bytes(&sha, &artifact).unwrap();
    if let Some(project) = attribute_project {
        store_e.record_attribution(&sha, project);
    }
    let router_e = MeshStreamRouter::new(
        executor_id.clone(),
        Arc::new(RwLock::new(reg_e.clone())),
        None,
        None,
    );
    router_e
        .set_cas_leg(
            store_e.clone(),
            CasServeHandler::from_store(store_e.clone()),
            CAS_MAX_TRANSFER_BYTES,
        )
        .await;
    let server_e = MeshTransportServer::start(
        executor_id.clone(),
        reg_e,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
    )
    .await
    .unwrap();
    server_e.set_stream_router(router_e.clone()).await;

    let dir_c = TempDir::new().unwrap();
    let mut reg_c = PeerRegistry::load_or_create(dir_c.path().join("peers.json")).unwrap();
    pin_record(
        &mut reg_c,
        &executor_id,
        Some(server_e.local_addr.to_string()),
        vec![],
    );
    let store_c = Arc::new(CasStore::new(dir_c.path().join("cas")).unwrap());
    let router_c = MeshStreamRouter::new(
        caller_id.clone(),
        Arc::new(RwLock::new(reg_c.clone())),
        None,
        None,
    );
    router_c
        .set_cas_leg(
            store_c.clone(),
            CasServeHandler::from_store(store_c.clone()),
            CAS_MAX_TRANSFER_BYTES,
        )
        .await;
    let server_c = MeshTransportServer::start(
        caller_id.clone(),
        reg_c,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
    )
    .await
    .unwrap();
    server_c.set_stream_router(router_c.clone()).await;

    let probe = MetaToolRpcRequest {
        call_id: "attr-probe".to_string(),
        tool_name: "noop".to_string(),
        input: serde_json::json!({}),
        caller_node_urn: caller_id.node_urn.clone(),
        locality: ExecutionLocality::Local,
        timestamp: 0,
    };
    let _ = router_c
        .call_tool(&executor_id.node_urn, probe, Duration::from_secs(10))
        .await;

    let pair = Pair {
        caller_router: router_c,
        caller_store: store_c,
        executor_urn: executor_id.node_urn.clone(),
        _dirs: vec![dir_e, dir_c],
    };
    (pair, sha, artifact)
}

/// Acceptance (a): a peer allowed only project A cannot obtain a project-B
/// blob by sending a project-A URN with a B digest — the digest is known and
/// travels in fetches/manifests, so serving by digest alone would bypass the
/// tenant boundary entirely.
#[tokio::test]
async fn test_cas_attribution_refuses_cross_project_digest() {
    let (pair, sha, _) =
        attribution_pair(vec!["project-alpha".to_string()], Some("project-beta")).await;
    let urn_alpha = "urn:kervan:artifact:project-alpha:payload";

    let err = pair
        .caller_router
        .fetch_artifact(
            &pair.executor_urn,
            urn_alpha,
            &sha,
            pair.caller_store.clone(),
        )
        .await
        .expect_err("a project-alpha URN must never resolve a project-beta blob");
    assert!(
        err.to_string().contains("not attributed") || err.to_string().contains("not found"),
        "refusal must name the attribution failure: {err}"
    );
    assert!(
        !pair.caller_store.contains(&sha),
        "a tenant-refused blob must never be cached by the caller"
    );
}

/// The control: with the URN naming the attributed project, the same digest
/// serves normally (tenant boundary intact, attribution corroborated).
#[tokio::test]
async fn test_cas_attribution_serves_matching_project() {
    let (pair, sha, artifact) =
        attribution_pair(vec!["project-beta".to_string()], Some("project-beta")).await;
    let urn_beta = "urn:kervan:artifact:project-beta:payload";

    let path = pair
        .caller_router
        .fetch_artifact(
            &pair.executor_urn,
            urn_beta,
            &sha,
            pair.caller_store.clone(),
        )
        .await
        .expect("a matching-project fetch serves the blob");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}

/// Legacy migration: a flat blob with NO attribution entry fails closed for
/// a scoped peer.
#[tokio::test]
async fn test_cas_legacy_unattributed_blob_fails_closed_for_scoped_peer() {
    let (pair, sha, _) = attribution_pair(vec!["project-alpha".to_string()], None).await;
    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("an unattributed blob must fail closed for a scoped peer");
    assert!(
        err.to_string().contains("not attributed") || err.to_string().contains("not found"),
        "refusal must name the attribution failure: {err}"
    );
    assert!(!pair.caller_store.contains(&sha));
}

/// Legacy migration: the same unattributed blob serves to a peer whose
/// allowlist covers every project ("*" wildcard).
#[tokio::test]
async fn test_cas_legacy_unattributed_blob_serves_wildcard_peer() {
    let (pair, sha, artifact) = attribution_pair(vec!["*".to_string()], None).await;
    let path = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect("a wildcard-tenanted peer may serve the legacy blob");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}
