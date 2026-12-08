// Hermetic tests for issues #445 and #446:
// Handshake identity binding, key denylist, strict attestation key resolution,
// responder frame validation, handshake prologue, and consent lifecycle.
//
// Wire-format note: hellos sign the timestamp (v2 payload) and beacons sign
// the alias (v2 canonical message); both sides must run the same binary
// family, which is the repo's lockstep daemon+client shipping policy.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use kervan_core::engine::team::{resolve_peer_verifying_key, RemoteNodeCapability};
use kervan_core::mesh::identity::hex_encode;
use kervan_core::mesh::noise::{build_initiator, build_responder, NOISE_PATTERN};
use kervan_core::mesh::{
    compute_sas_code, HandshakeHello, HandshakeOutcome, MeshClient, MeshFrame, MeshFrameCodec,
    MeshFrameType, MeshTransportServer, NodeIdentity, PeerRegistry, TrustTier, WireScrubber,
};
use snow::Builder;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;
use tokio_util::codec::Framed;

fn remote_capability(id: &NodeIdentity) -> RemoteNodeCapability {
    RemoteNodeCapability {
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: id.alias.clone(),
        capabilities: vec![],
        is_reachable: true,
        trust_tier: None,
        allowed_projects: vec![],
    }
}

/// #445 acceptance: a hello advertising a node URN that does not bind to the
/// presented signing key fails verification — even when the signature over
/// the forged URN is valid (the identity-squatting exploit from the issue).
#[test]
fn test_hello_rejects_urn_not_bound_to_signing_key() {
    let attacker = NodeIdentity::generate(Some("attacker".to_string()));
    let victim = NodeIdentity::generate(Some("victim".to_string()));

    let (_, attacker_noise_pub) = attacker.derive_noise_static_keypair();
    let noise_hex = hex_encode(&attacker_noise_pub);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    // Honest hello verifies.
    let honest = HandshakeHello::create(&attacker, &attacker_noise_pub).expect("create hello");
    assert!(honest.verify(&attacker_noise_pub).is_ok());

    // Exploit from the issue: the attacker signs the VICTIM's URN with their
    // own key. Before the fix this was self-consistent and accepted.
    let exploit_payload = format!("{}:{}:{}", victim.node_urn, noise_hex, ts);
    let exploit_sig = attacker.sign(exploit_payload.as_bytes()).expect("sign");
    let forged = HandshakeHello {
        node_urn: victim.node_urn.clone(),
        alias: "victim-alias".to_string(),
        public_key_base64: attacker.public_key_base64.clone(),
        signature_base64: BASE64.encode(exploit_sig),
        timestamp: ts,
        listen_port: None,
    };
    let err = forged
        .verify(&attacker_noise_pub)
        .expect_err("URN/key mismatch must be rejected");
    assert!(
        err.to_string().contains("does not bind"),
        "error must name the URN binding failure: {err}"
    );

    // A naive URN swap (invalid signature AND mismatched URN) also fails.
    let mut swapped = honest.clone();
    swapped.node_urn = victim.node_urn.clone();
    assert!(swapped.verify(&attacker_noise_pub).is_err());

    // A node_urn that is not the prefix + 64 lowercase hex of the presented
    // key (e.g. uppercase or truncated id) cannot pass either.
    let mut weird = honest.clone();
    weird.node_urn = weird.node_urn.to_ascii_uppercase();
    assert!(weird.verify(&attacker_noise_pub).is_err());
}

/// #445 acceptance: a hello whose timestamp sits outside the skew window is
/// rejected; the timestamp is bound into the signature so stale signatures
/// cannot be replayed with a fresh timestamp.
#[test]
fn test_hello_rejects_stale_timestamp() {
    let node = NodeIdentity::generate(Some("stale-node".to_string()));
    let (_, noise_pub) = node.derive_noise_static_keypair();

    let mut hello = HandshakeHello::create(&node, &noise_pub).expect("create hello");
    assert!(hello.verify(&noise_pub).is_ok());

    hello.timestamp -= kervan_core::mesh::noise::HELLO_MAX_SKEW_SECS + 5;
    let err = hello
        .clone()
        .verify(&noise_pub)
        .expect_err("stale hello must be rejected");
    assert!(
        err.to_string().contains("skew window"),
        "error must name the freshness window: {err}"
    );

    // Future-dated beyond the window is equally rejected.
    hello.timestamp += 2 * (kervan_core::mesh::noise::HELLO_MAX_SKEW_SECS + 5);
    assert!(hello.verify(&noise_pub).is_err());

    // Moving the timestamp invalidates the signature (timestamp is bound in).
    let mut retimed = HandshakeHello::create(&node, &noise_pub).expect("create hello");
    retimed.timestamp += 1;
    assert!(retimed.verify(&noise_pub).is_err());
}

/// #446 acceptance: a non-handshake first frame is rejected by the responder
/// before reaching the Noise handshake reader, and no session or consent
/// entry is created.
#[tokio::test]
async fn test_responder_rejects_non_handshake_first_frame() {
    let dir = TempDir::new().expect("TempDir");
    let id_b = NodeIdentity::load_or_create(
        dir.path().join("identity.json"),
        Some("responder".to_string()),
    )
    .expect("Identity B");
    let reg_b = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("Registry B");

    let mesh_cfg = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let server_b =
        MeshTransportServer::start(id_b, reg_b, &mesh_cfg, Arc::new(WireScrubber::default()))
            .await
            .expect("Start server");

    let stream = tokio::net::TcpStream::connect(server_b.local_addr.to_string())
        .await
        .expect("Connect TCP");
    let mut framed = Framed::new(stream, MeshFrameCodec::pre_auth());

    // A well-formed frame whose type is not Handshake — e.g. a Ping — must
    // never be fed into the handshake reader.
    framed
        .send(MeshFrame::new(0, MeshFrameType::Ping, vec![1, 2, 3, 4]))
        .await
        .expect("Send ping frame");

    let result = tokio::time::timeout(Duration::from_secs(5), framed.next()).await;
    match result {
        Ok(None) => {} // server dropped the connection, as expected
        Ok(Some(Err(_))) => {}
        Ok(Some(Ok(frame))) => {
            panic!(
                "responder must not answer a non-handshake frame, got type {:?}",
                frame.frame_type
            );
        }
        Err(_) => panic!("server should close the connection promptly"),
    }

    // No quarantine entry, no active session.
    assert!(server_b.list_pending().await.is_empty());
    assert!(server_b.state.active_sessions.read().await.is_empty());
    server_b.shutdown();
}

/// #446 acceptance: handshakes with mismatched prologues fail, and the
/// handshake transcript (hash/SAS) differs when the prologue differs.
#[test]
fn test_prologue_mismatch_fails_handshake_and_transcripts_differ() {
    let node_a = NodeIdentity::generate(Some("prologue-a".to_string()));
    let node_b = NodeIdentity::generate(Some("prologue-b".to_string()));
    let secret_a = node_a.derive_noise_static_secret();
    let secret_b = node_b.derive_noise_static_secret();

    // 1. A builder with a foreign prologue cannot handshake with our
    //    responder: msg1 is plaintext, so the mismatch surfaces at msg2.
    let mut rogue_initiator = Builder::new(NOISE_PATTERN.parse().expect("pattern"))
        .prologue(b"kervan-mesh/0-impostor")
        .expect("prologue")
        .local_private_key(&secret_a)
        .expect("key")
        .build_initiator()
        .expect("rogue initiator");
    let mut responder = build_responder(&node_b).expect("responder");

    let mut buf1 = [0u8; 1024];
    let mut payload = [0u8; 1024];
    let len1 = rogue_initiator
        .write_message(&[], &mut buf1)
        .expect("write msg1");
    // msg1 itself is unencrypted in XX, so the responder accepts the bytes.
    responder
        .read_message(&buf1[..len1], &mut payload)
        .expect("msg1 is plaintext");
    let mut buf2 = [0u8; 1024];
    let len2 = responder.write_message(&[], &mut buf2).expect("write msg2");
    // The initiator must reject msg2: the transcript hash diverged at the
    // prologue, so the AEAD tag cannot verify.
    assert!(
        rogue_initiator
            .read_message(&buf2[..len2], &mut payload)
            .is_err(),
        "prologue mismatch must fail the handshake"
    );

    // 2. Two complete handshakes that differ only in prologue produce
    //    different transcript hashes (hence different SAS codes).
    let mut pair_one_a = Builder::new(NOISE_PATTERN.parse().expect("pattern"))
        .prologue(b"kervan-mesh/1-prologue-test-A")
        .expect("prologue")
        .local_private_key(&secret_a)
        .expect("key")
        .build_initiator()
        .expect("initiator a");
    let mut pair_one_b = Builder::new(NOISE_PATTERN.parse().expect("pattern"))
        .prologue(b"kervan-mesh/1-prologue-test-A")
        .expect("prologue")
        .local_private_key(&secret_b)
        .expect("key")
        .build_responder()
        .expect("responder a");

    let mut pair_two_a = Builder::new(NOISE_PATTERN.parse().expect("pattern"))
        .prologue(b"kervan-mesh/1-prologue-test-B")
        .expect("prologue")
        .local_private_key(&secret_a)
        .expect("key")
        .build_initiator()
        .expect("initiator b");
    let mut pair_two_b = Builder::new(NOISE_PATTERN.parse().expect("pattern"))
        .prologue(b"kervan-mesh/1-prologue-test-B")
        .expect("prologue")
        .local_private_key(&secret_b)
        .expect("key")
        .build_responder()
        .expect("responder b");

    let run = |init: &mut snow::HandshakeState, resp: &mut snow::HandshakeState| -> [u8; 32] {
        let mut m1 = [0u8; 1024];
        let mut m2 = [0u8; 1024];
        let mut m3 = [0u8; 1024];
        let mut scratch = [0u8; 1024];
        let l1 = init.write_message(&[], &mut m1).expect("msg1");
        resp.read_message(&m1[..l1], &mut scratch).expect("msg1");
        let l2 = resp.write_message(&[], &mut m2).expect("msg2");
        init.read_message(&m2[..l2], &mut scratch).expect("msg2");
        let l3 = init.write_message(&[], &mut m3).expect("msg3");
        resp.read_message(&m3[..l3], &mut scratch).expect("msg3");
        let _ = l3;
        let mut hash_a = [0u8; 32];
        let mut hash_b = [0u8; 32];
        hash_a.copy_from_slice(init.get_handshake_hash());
        hash_b.copy_from_slice(resp.get_handshake_hash());
        assert_eq!(hash_a, hash_b, "both sides mix the same prologue");
        hash_a
    };

    let hash_one = run(&mut pair_one_a, &mut pair_one_b);
    let hash_two = run(&mut pair_two_a, &mut pair_two_b);
    assert_ne!(
        hash_one, hash_two,
        "transcript must be bound to the prologue"
    );
    assert_ne!(
        compute_sas_code(&hash_one),
        compute_sas_code(&hash_two),
        "SAS derives from the prologue-bound transcript"
    );

    // 3. The real builders agree with each other (same prologue on both).
    let mut real_initiator = build_initiator(&node_a).expect("build initiator");
    let mut real_responder = build_responder(&node_b).expect("build responder");
    let real_hash = run(&mut real_initiator, &mut real_responder);
    assert_ne!(
        real_hash, hash_one,
        "real prologue differs from test strings"
    );
}

/// #445 acceptance: a pinned registry record whose stored key cannot be
/// decoded fails attestation verification closed instead of silently
/// degrading to the peer's self-declared node id. Two peers sharing an alias
/// resolve deterministically by URN.
#[tokio::test]
async fn test_corrupt_pinned_record_key_fails_closed_in_attestation() {
    let dir = TempDir::new().expect("TempDir");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("Registry"),
    ));

    let worker = NodeIdentity::generate(Some("honest-worker".to_string()));
    let twin = NodeIdentity::generate(Some("honest-worker".to_string())); // alias collision

    {
        let mut reg = registry.write().await;
        let mut pinned = worker.clone();
        pinned.public_key_base64 = "!!!not-base64!!!".to_string();
        reg.pin_peer(peer_record(&pinned)).expect("Pin corrupt");
        reg.pin_peer(peer_record(&twin)).expect("Pin twin");
    }

    // Corrupt pinned record: error, never the node_id fallback.
    let err = resolve_peer_verifying_key(&remote_capability(&worker), Some(&registry))
        .await
        .expect_err("corrupt pinned key must fail closed");
    assert!(
        err.to_string().contains("undecodable"),
        "error must name the corrupt record: {err}"
    );

    // Alias twins sharing an alias resolve deterministically by URN: the
    // honest twin (whose pinned key is well-formed) verifies.
    let vk = resolve_peer_verifying_key(&remote_capability(&twin), Some(&registry))
        .await
        .expect("twin resolves strictly by URN");
    assert_eq!(hex_encode(&vk.to_bytes()), twin.node_id);

    // Absent pinned record: documented node_id fallback still works.
    let stranger = NodeIdentity::generate(Some("stranger".to_string()));
    let vk = resolve_peer_verifying_key(&remote_capability(&stranger), Some(&registry))
        .await
        .expect("absent record falls back to node_id hex");
    assert_eq!(hex_encode(&vk.to_bytes()), stranger.node_id);
}

fn peer_record(id: &NodeIdentity) -> kervan_core::mesh::MeshPeer {
    kervan_core::mesh::MeshPeer {
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: id.alias.clone(),
        public_key_base64: id.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    }
}

/// #446 acceptance + #445 denylist: approving a first encounter never
/// pre-seeds an active session; blocking records the peer's keys, so after
/// the pinned record is removed the same identity cannot even reach the
/// consent card again; unblocking clears the denylist and consent is
/// reachable once more.
#[tokio::test]
async fn test_consent_lifecycle_no_preseeded_session_and_key_denylist() {
    let dir_a = TempDir::new().expect("TempDir A");
    let dir_b = TempDir::new().expect("TempDir B");

    let id_a = NodeIdentity::load_or_create(
        dir_a.path().join("identity.json"),
        Some("node-a".to_string()),
    )
    .expect("Identity A");
    let reg_a = PeerRegistry::load_or_create(dir_a.path().join("peers_a.json")).expect("Reg A");
    let reg_a_lock = Arc::new(RwLock::new(reg_a));

    let id_b = NodeIdentity::load_or_create(
        dir_b.path().join("identity.json"),
        Some("node-b".to_string()),
    )
    .expect("Identity B");
    let reg_b = PeerRegistry::load_or_create(dir_b.path().join("peers_b.json")).expect("Reg B");

    let mesh_cfg = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let server_b = MeshTransportServer::start(
        id_b.clone(),
        reg_b,
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("Start server B");
    let endpoint_b = server_b.local_addr.to_string();

    // Step 1: first encounter A -> B, then approve.
    let outcome = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("First connect");
    let candidate_b = match outcome {
        HandshakeOutcome::Quarantined { candidate_peer, .. } => candidate_peer,
        HandshakeOutcome::Established(_) => panic!("expected first-encounter quarantine"),
    };
    // Pin B on A so the initiator side recognises the peer on reconnect.
    {
        let mut ra = reg_a_lock.write().await;
        ra.pin_peer(candidate_b).expect("Pin B on A");
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let pending = server_b.list_pending().await;
    assert_eq!(pending.len(), 1);
    server_b
        .approve_consent(&pending[0].candidate_peer.node_id, TrustTier::Worker)
        .await
        .expect("Approve consent");

    // #446: approval must NOT pre-seed an active session without a stream.
    let active = server_b.list_active_peers().await;
    assert!(
        active.is_empty(),
        "approved first encounter must not pre-seed an active session: {active:?}"
    );

    // Step 2: zero-touch reconnect establishes normally (pinned path).
    let reconnect = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("Reconnect");
    assert!(matches!(reconnect, HandshakeOutcome::Established(_)));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server_b.list_active_peers().await.len(), 1);

    // Step 3: block — the denylist captures the identity key AND the Noise
    // static key observed on the live session.
    let blocked = server_b
        .block_peer(&id_a.node_urn)
        .await
        .expect("Block")
        .expect("Found");
    assert_eq!(blocked.trust_tier, TrustTier::Untrusted);
    {
        let reg = server_b.state.registry.read().await;
        let records = reg.blocked_key_records();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].identity_key_base64.as_deref(),
            Some(id_a.public_key_base64.as_str())
        );
        assert!(
            records[0].noise_static_key_hex.is_some(),
            "block of a connected peer captures its Noise static key"
        );
    }
    assert!(server_b.list_active_peers().await.is_empty());

    // Blocked (tier) reconnection fails closed.
    let attempt = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone()).await;
    assert!(attempt.is_err(), "blocked peer handshake must fail");

    // Step 4: remove the pinned record entirely — revocation by key must
    // still hold: no fresh consent card for the same identity.
    server_b
        .remove_peer(&id_a.node_urn)
        .await
        .expect("Remove peer");
    {
        let reg = server_b.state.registry.read().await;
        assert!(reg.get_peer(&id_a.node_id).is_none());
    }
    let attempt = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone()).await;
    let err = match attempt {
        Err(e) => e,
        Ok(_) => panic!("denylisted key must be rejected outright"),
    };
    assert!(
        err.to_string().contains("denylisted"),
        "error must name the key denylist: {err}"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        server_b.list_pending().await.is_empty(),
        "denylisted key must not reach the consent card"
    );

    // Step 5: unblock clears the denylist; the identity can be paired again.
    server_b
        .unblock_peer(&id_a.node_urn, TrustTier::Worker)
        .await
        .expect("Unblock");
    {
        let reg = server_b.state.registry.read().await;
        assert!(reg.blocked_key_records().is_empty());
    }
    let again = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("Reconnect after unblock");
    assert!(matches!(again, HandshakeOutcome::Quarantined { .. }));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server_b.list_pending().await.len(), 1);

    server_b.shutdown();
}

#[test]
fn test_key_denylist_blocks_reentry_under_new_urn() {
    use kervan_core::mesh::peers::{MeshPeer, PeerRegistry, TrustTier};
    let dir = tempfile::TempDir::new().expect("TempDir");
    let path = dir.path().join("mesh_peers.json");
    let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

    let peer = MeshPeer {
        node_id: "aa11".to_string(),
        node_urn: "urn:kervan:node:aa11".to_string(),
        alias: "revoked-worker".to_string(),
        public_key_base64: "aWRlbnRpdHkta2V5".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 10,
        last_seen_at: 10,
        pinned_at: 10,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    reg.pin_peer(peer).expect("Pin peer");
    reg.block_peer("aa11", Some("aa".repeat(32)).as_deref())
        .expect("Block")
        .expect("Found");

    assert!(reg.is_key_blocked("aWRlbnRpdHkta2V5", &"bb".repeat(32)));
    assert!(reg.is_key_blocked("c2VuYXRpb24ta2V5", &"aa".repeat(32)));
    assert!(!reg.is_key_blocked("unknown-key", &"cc".repeat(32)));

    let mut reloaded = PeerRegistry::load_or_create(&path).expect("Reload");
    assert_eq!(reloaded.blocked_key_records().len(), 1);
    assert!(reloaded.is_key_blocked("aWRlbnRpdHkta2V5", &"bb".repeat(32)));

    reloaded
        .unblock_peer("aa11", TrustTier::Worker)
        .expect("Unblock")
        .expect("Found");
    assert!(!reloaded.is_key_blocked("aWRlbnRpdHkta2V5", &"aa".repeat(32)));
    assert!(reloaded.blocked_key_records().is_empty());
}

#[test]
fn test_record_heartbeat_caps_stored_endpoints() {
    use kervan_core::mesh::peers::{MeshPeer, PeerRegistry, TrustTier, MAX_PEER_ENDPOINTS};
    let dir = tempfile::TempDir::new().expect("TempDir");
    let path = dir.path().join("mesh_peers.json");
    let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

    let peer = MeshPeer {
        node_id: "cap-peer".to_string(),
        node_urn: "urn:kervan:node:cap-peer".to_string(),
        alias: "capped".to_string(),
        public_key_base64: "Y2FwLWtleQ==".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec!["10.0.0.1:1".to_string()],
        first_seen_at: 10,
        last_seen_at: 10,
        pinned_at: 10,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    reg.pin_peer(peer).expect("Pin peer");

    for i in 2..=MAX_PEER_ENDPOINTS + 4 {
        reg.record_heartbeat("cap-peer", Some(&format!("10.0.0.{i}:1")))
            .expect("Heartbeat");
    }

    let stored = reg.get_peer("cap-peer").expect("Peer").endpoints.clone();
    assert_eq!(stored.len(), MAX_PEER_ENDPOINTS);
    assert!(!stored.contains(&"10.0.0.1:1".to_string()));
    assert!(stored.contains(&format!("10.0.0.{}:1", MAX_PEER_ENDPOINTS + 4)));
}

#[test]
fn test_concurrent_registry_mutations() {
    use kervan_core::mesh::peers::{MeshPeer, PeerRegistry, TrustTier};
    let dir = tempfile::TempDir::new().expect("TempDir");
    let path = dir.path().join("mesh_peers.json");

    let mut reg1 = PeerRegistry::load_or_create(&path).expect("Create reg1");
    let mut reg2 = PeerRegistry::load_or_create(&path).expect("Create reg2");

    let make = |id: &str, alias: &str, pk: &str| MeshPeer {
        node_id: id.to_string(),
        node_urn: format!("urn:kervan:node:{id}"),
        alias: alias.to_string(),
        public_key_base64: pk.to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 10,
        last_seen_at: 10,
        pinned_at: 10,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };

    reg1.pin_peer(make("node_1", "worker-1", "cGsx"))
        .expect("Pin p1");
    assert!(reg2.reload_if_modified().expect("Reg2 reload"));
    assert!(reg2.get_peer("node_1").is_some());
    reg2.pin_peer(make("node_2", "worker-2", "cGsy"))
        .expect("Pin p2");
    assert!(reg1.reload_if_modified().expect("Reg1 reload"));
    assert!(reg1.get_peer("node_1").is_some());
    assert!(reg1.get_peer("node_2").is_some());
}

/// #448 / #605: the accepted-connection queue is bounded. With a single
/// permit held by the first socket, a second peer is refused rather than
/// spawning another handshake handler. Loopback only — no real home state.
#[tokio::test]
async fn test_saturated_connection_queue_drops_extra_peer() {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpStream;

    let dir = TempDir::new().expect("TempDir");
    let id = NodeIdentity::load_or_create(
        dir.path().join("identity.json"),
        Some("saturated-server".to_string()),
    )
    .expect("Identity");
    let reg = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("Registry");
    let cfg = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        max_concurrent_connections: 1,
        ..Default::default()
    };
    let server = MeshTransportServer::start(id, reg, &cfg, Arc::new(WireScrubber::default()))
        .await
        .expect("Start server");

    // First socket is accepted and holds the only connection permit.
    let _first = TcpStream::connect(server.local_addr.to_string())
        .await
        .expect("First connect");
    for _ in 0..50 {
        if server.state.connection_permits.available_permits() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        server.state.connection_permits.available_permits(),
        0,
        "first connection must hold the only permit"
    );

    // The extra peer is refused at accept time: the server drops the socket,
    // so the client observes EOF without completing a handshake.
    let mut extra = TcpStream::connect(server.local_addr.to_string())
        .await
        .expect("Extra connect");
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), extra.read(&mut buf))
        .await
        .expect("server must close the extra socket promptly")
        .expect("read");
    assert_eq!(read, 0, "saturated queue must drop the extra peer");
    assert!(
        server.list_pending().await.is_empty(),
        "no consent card from dropped peer"
    );
    server.shutdown();
}

#[test]
fn test_noise_handshake_and_session_encryption() {
    use kervan_core::mesh::{MeshPeer, NoiseSession};

    let node_a = NodeIdentity::generate(Some("node-a".to_string()));
    let node_b = NodeIdentity::generate(Some("node-b".to_string()));

    let mut initiator = build_initiator(&node_a).expect("build initiator");
    let mut responder = build_responder(&node_b).expect("build responder");

    let mut buf_msg1 = [0u8; 1024];
    let mut buf_msg2 = [0u8; 1024];
    let mut buf_msg3 = [0u8; 1024];

    let len1 = initiator.write_message(&[], &mut buf_msg1).unwrap();
    let mut payload_buf = [0u8; 1024];
    responder
        .read_message(&buf_msg1[..len1], &mut payload_buf)
        .unwrap();

    let (_, pub_b) = node_b.derive_noise_static_keypair();
    let hello_b = HandshakeHello::create(&node_b, &pub_b).expect("create hello b");
    let hello_b_json = serde_json::to_vec(&hello_b).unwrap();
    let len2 = responder
        .write_message(&hello_b_json, &mut buf_msg2)
        .unwrap();

    let len_read = initiator
        .read_message(&buf_msg2[..len2], &mut payload_buf)
        .unwrap();
    let decoded_hello_b: HandshakeHello = serde_json::from_slice(&payload_buf[..len_read]).unwrap();
    assert_eq!(decoded_hello_b.alias, "node-b");
    decoded_hello_b
        .verify(initiator.get_remote_static().unwrap())
        .expect("verify b");

    let (_, pub_a) = node_a.derive_noise_static_keypair();
    let hello_a = HandshakeHello::create(&node_a, &pub_a).expect("create hello a");
    let hello_a_json = serde_json::to_vec(&hello_a).unwrap();
    let len3 = initiator
        .write_message(&hello_a_json, &mut buf_msg3)
        .unwrap();

    let len_read_a = responder
        .read_message(&buf_msg3[..len3], &mut payload_buf)
        .unwrap();
    let decoded_hello_a: HandshakeHello =
        serde_json::from_slice(&payload_buf[..len_read_a]).unwrap();
    assert_eq!(decoded_hello_a.alias, "node-a");
    decoded_hello_a
        .verify(responder.get_remote_static().unwrap())
        .expect("verify a");

    let sas_a = compute_sas_code(initiator.get_handshake_hash());
    let sas_b = compute_sas_code(responder.get_handshake_hash());
    assert_eq!(sas_a, sas_b);

    let transport_a = initiator.into_transport_mode().unwrap();
    let transport_b = responder.into_transport_mode().unwrap();

    let dummy_peer = MeshPeer {
        node_id: "test".to_string(),
        node_urn: "urn:test".to_string(),
        alias: "test".to_string(),
        public_key_base64: "test".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 0,
        last_seen_at: 0,
        pinned_at: 0,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };

    let session_a = NoiseSession::new(transport_a, dummy_peer.clone());
    let session_b = NoiseSession::new(transport_b, dummy_peer);

    let secret_msg = b"fleet-mesh-distributed-payload";
    let ciphertext = session_a.encrypt(secret_msg).unwrap();
    let decrypted = session_b.decrypt(&ciphertext).unwrap();
    assert_eq!(decrypted, secret_msg);
}
