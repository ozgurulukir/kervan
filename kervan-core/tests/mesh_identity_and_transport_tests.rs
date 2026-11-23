// Hermetic Multi-Instance Tests for Plan 23A:
// Cryptographic Node Identity, Trust Handshake & Secure Mesh Transport

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use kervan_core::config::{KervanConfig, MeshConfig, PROJECT_OVERRIDABLE_KEYS};
use kervan_core::mesh::{
    AttestationError, HandshakeOutcome, MeshClient, MeshTransportServer, NodeIdentity,
    PeerRegistry, ToolAttestationEnvelope, TrustTier, WireScrubber,
};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::RwLock;

#[test]
fn test_node_identity_creation_and_seclusion() {
    let dir = TempDir::new().expect("TempDir");
    let identity_path = dir.path().join("mesh_identity.json");

    let id = NodeIdentity::load_or_create(&identity_path, Some("sovereign-node".to_string()))
        .expect("Create identity");

    assert_eq!(id.alias, "sovereign-node");
    assert!(id.node_urn.starts_with("urn:kervan:node:"));
    assert_eq!(id.node_id.len(), 64);
    assert_eq!(id.secret_key_bytes.len(), 32);

    // Verify seclusion: serialization must NEVER include secret_key_bytes or raw key representations
    let serialized = serde_json::to_string(&id).expect("Serialize");
    assert!(!serialized.contains("secret_key_bytes"));
    assert!(
        !serialized.contains(&kervan_core::mesh::identity::hex_encode(
            &id.secret_key_bytes
        ))
    );
    assert!(!serialized.contains(&BASE64.encode(&id.secret_key_bytes)));

    // Verify debug formatting masks private keys
    let debug_out = format!("{:?}", id);
    assert!(debug_out.contains("[REDACTED_PRIVATE_KEY]"));

    // Verify file persistence permissions and roundtrip
    let reloaded = NodeIdentity::load_or_create(&identity_path, None).expect("Reload");
    assert_eq!(id.node_id, reloaded.node_id);
    assert_eq!(id.node_urn, reloaded.node_urn);
    assert_eq!(id.public_key_base64, reloaded.public_key_base64);
}

#[test]
fn test_cryptographic_attestation_envelope() {
    let id_worker = NodeIdentity::generate(Some("gpu-worker-01".to_string()));
    let vk = id_worker.verifying_key().expect("Verifying key");

    let payload = br#"{"tool":"bash","output":"build successful","exit_code":0}"#;
    let envelope =
        ToolAttestationEnvelope::sign("call-uuid-99", &id_worker, payload).expect("Sign envelope");

    assert_eq!(envelope.call_id, "call-uuid-99");
    assert_eq!(envelope.executing_node_urn, id_worker.node_urn);

    // 1. Legitimate verification succeeds
    assert!(envelope
        .verify(&vk, payload, &id_worker.node_urn, None)
        .is_ok());

    // 2. Tampered payload is rejected
    let tampered = br#"{"tool":"bash","output":"malicious injection","exit_code":0}"#;
    assert!(matches!(
        envelope.verify(&vk, tampered, &id_worker.node_urn, None),
        Err(AttestationError::PayloadHashMismatch { .. })
    ));

    // 3. Foreign key is rejected
    let id_imposter = NodeIdentity::generate(Some("imposter".to_string()));
    let vk_imposter = id_imposter.verifying_key().expect("Imposter key");
    assert!(matches!(
        envelope.verify(&vk_imposter, payload, &id_worker.node_urn, None),
        Err(AttestationError::InvalidSignature { .. })
    ));
}

#[test]
fn test_wire_scrubber_redaction() {
    let scrubber = WireScrubber::new(&["super-secret-daemon-token-999".to_string()]);

    let raw = "Sending payload with super-secret-daemon-token-999 and sk-ant-api03-abcdef1234567890abcdef1234567890";
    let scrubbed = scrubber.scrub_text(raw);

    assert!(!scrubbed.contains("super-secret-daemon-token-999"));
    assert!(!scrubbed.contains("sk-ant-api03"));
    assert!(scrubbed.contains("[REDACTED_SECRET]"));
}

#[test]
fn test_config_security_isolation_for_mesh() {
    // Invariant: PROJECT_OVERRIDABLE_KEYS must NEVER contain mesh.*
    for key in PROJECT_OVERRIDABLE_KEYS.iter() {
        assert!(
            !key.starts_with("mesh"),
            "Security violation: key '{key}' found in PROJECT_OVERRIDABLE_KEYS"
        );
    }

    let mut config = KervanConfig::default();
    assert!(!config.mesh.enabled);
    assert_eq!(config.mesh.listen_port, 4242);

    // Untrusted project json attempt to enable mesh or rebind port
    let untrusted_json = serde_json::json!({
        "mesh": {
            "enabled": true,
            "listen_port": 1337
        },
        "mesh.enabled": true
    });

    config.merge_project_override(&untrusted_json);

    // Verify that project-local override was strictly rejected
    assert!(!config.mesh.enabled);
    assert_eq!(config.mesh.listen_port, 4242);
}

#[tokio::test]
async fn test_end_to_end_handshake_first_encounter_and_reconnection() {
    let dir_a = TempDir::new().expect("TempDir A");
    let dir_b = TempDir::new().expect("TempDir B");

    let id_a = NodeIdentity::load_or_create(
        dir_a.path().join("identity.json"),
        Some("node-a".to_string()),
    )
    .expect("Identity A");
    let reg_a = PeerRegistry::load_or_create(dir_a.path().join("peers.json")).expect("Registry A");

    let id_b = NodeIdentity::load_or_create(
        dir_b.path().join("identity.json"),
        Some("node-b".to_string()),
    )
    .expect("Identity B");
    let reg_b = PeerRegistry::load_or_create(dir_b.path().join("peers.json")).expect("Registry B");

    let mesh_cfg_b = MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0, // Dynamic port assignment
        ..Default::default()
    };

    let scrubber_b = WireScrubber::default();
    let server_b =
        MeshTransportServer::start(id_b.clone(), reg_b, &mesh_cfg_b, Arc::new(scrubber_b))
            .await
            .expect("Start server B");

    let endpoint_b = server_b.local_addr.to_string();
    let reg_a_lock = Arc::new(RwLock::new(reg_a));

    // ─────────────────────────────────────────────────────────────
    // Step 1: First Encounter Connection (Node A -> Node B)
    // ─────────────────────────────────────────────────────────────
    let outcome = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("Connect to B");

    let candidate = match outcome {
        HandshakeOutcome::Quarantined {
            candidate_peer,
            sas_code,
            ..
        } => {
            assert_eq!(candidate_peer.alias, "node-b");
            assert_eq!(candidate_peer.node_urn, id_b.node_urn);
            assert_eq!(candidate_peer.public_key_base64, id_b.public_key_base64);
            assert_eq!(sas_code.len(), 7); // e.g. "123-456"
            candidate_peer
        }
        HandshakeOutcome::Established(_) => panic!("Expected first encounter to be quarantined"),
    };

    // Pin Node B into Node A's registry
    {
        let mut ra = reg_a_lock.write().await;
        ra.pin_peer(candidate).expect("Pin B on A");
    }

    // Wait for server B to process incoming connection into Consent Gate
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let pending_b = server_b.list_pending().await;
    assert_eq!(pending_b.len(), 1);
    assert_eq!(pending_b[0].candidate_peer.alias, "node-a");
    assert_eq!(pending_b[0].candidate_peer.node_urn, id_a.node_urn);

    // Operator grants consent on Node B for Node A as Worker
    let approved_peer = server_b
        .approve_consent(&pending_b[0].candidate_peer.node_id, TrustTier::Worker)
        .await
        .expect("Approve consent");

    assert_eq!(approved_peer.alias, "node-a");
    assert_eq!(approved_peer.trust_tier, TrustTier::Worker);

    // Verify Node A is now recorded and pinned in Node B's registry
    {
        let reg_b_read = server_b.state.registry.read().await;
        let pinned = reg_b_read.get_peer(&id_a.node_id).expect("Pinned on B");
        assert_eq!(pinned.public_key_base64, id_a.public_key_base64);
    }

    // ─────────────────────────────────────────────────────────────
    // Step 2: Zero-Touch Reconnection
    // ─────────────────────────────────────────────────────────────
    let reconnect_outcome = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("Reconnect to B");

    match reconnect_outcome {
        HandshakeOutcome::Established(session) => {
            assert_eq!(session.remote_peer.alias, "node-b");
            assert_eq!(session.remote_peer.node_urn, id_b.node_urn);
        }
        HandshakeOutcome::Quarantined { .. } => {
            panic!("Expected zero-touch reconnection to be Established immediately without prompt");
        }
    }

    // ─────────────────────────────────────────────────────────────
    // Step 3: Key Tampering Rejection & Imposter Quarantine
    // ─────────────────────────────────────────────────────────────
    // Node C connects claiming alias "node-a", but has a different key
    let id_c =
        NodeIdentity::load_or_create(dir_a.path().join("rogue.json"), Some("node-a".to_string()))
            .expect("Identity C");
    let reg_c_lock = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir_a.path().join("c_peers.json")).unwrap(),
    ));

    let rogue_attempt = MeshClient::connect(&endpoint_b, &id_c, reg_c_lock).await;
    assert!(rogue_attempt.is_ok());
    match rogue_attempt.unwrap() {
        HandshakeOutcome::Quarantined { candidate_peer, .. } => {
            // From client C's perspective, the remote endpoint is Server B
            assert_eq!(candidate_peer.alias, "node-b");
            assert_eq!(candidate_peer.node_id, id_b.node_id);
        }
        HandshakeOutcome::Established(_) => panic!("Imposter must not be established as trusted"),
    }

    // From Server B's perspective, the incoming connection from C claims alias "node-a",
    // but has an entirely different node_id, so it CANNOT impersonate the pinned Node A!
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let pending_b = server_b.list_pending().await;
    let imposter = pending_b
        .iter()
        .find(|p| p.candidate_peer.node_id == id_c.node_id)
        .expect("Imposter in quarantine");
    assert_ne!(imposter.candidate_peer.node_id, id_a.node_id);
    assert_eq!(imposter.candidate_peer.alias, "node-a");

    // Also test direct tamper rejection: if a peer's public key diverges from its pinned key in registry
    let tampered_status = server_b
        .state
        .registry
        .read()
        .await
        .verify_peer_key(&id_a.node_id, "dGFtcGVyZWQta2V5");
    assert!(matches!(
        tampered_status,
        kervan_core::mesh::PeerKeyStatus::KeyMismatch { .. }
    ));

    // ─────────────────────────────────────────────────────────────
    // Step 4: Block Node A & Verify Fail-Closed Reconnection
    // ─────────────────────────────────────────────────────────────
    let blocked_peer = server_b
        .block_peer(&id_a.node_urn)
        .await
        .expect("Block Node A")
        .expect("Found Node A");
    assert_eq!(blocked_peer.trust_tier, TrustTier::Untrusted);

    {
        let reg_b = server_b.state.registry.read().await;
        assert!(reg_b.is_blocked(&id_a.node_id));
        assert_eq!(reg_b.list_blocked().len(), 1);
        assert_eq!(reg_b.list_approved().len(), 0);
    }

    // Attempting reconnection while blocked must fail closed
    let blocked_attempt = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone()).await;
    let err_str = match blocked_attempt {
        Err(e) => e.to_string(),
        Ok(_) => panic!("Blocked node must be rejected during handshake"),
    };
    assert!(
        // #445: the key denylist can now reject before the tier check, so
        // the denylist wording is accepted alongside the tier wording.
        err_str.contains("blocked")
            || err_str.contains("Permission denied")
            || err_str.contains("untrusted")
            || err_str.contains("denylisted"),
        "Error message should indicate node is blocked/untrusted: {err_str}"
    );

    // ─────────────────────────────────────────────────────────────
    // Step 5: Unblock Node A & Verify Restored Connection
    // ─────────────────────────────────────────────────────────────
    let unblocked_peer = server_b
        .unblock_peer("node-a", TrustTier::Worker)
        .await
        .expect("Unblock Node A")
        .expect("Found Node A");
    assert_eq!(unblocked_peer.trust_tier, TrustTier::Worker);

    {
        let reg_b = server_b.state.registry.read().await;
        assert!(!reg_b.is_blocked(&id_a.node_id));
        assert_eq!(reg_b.list_approved().len(), 1);
        assert_eq!(reg_b.list_blocked().len(), 0);
    }

    // Reconnection now succeeds smoothly
    let restored = MeshClient::connect(&endpoint_b, &id_a, reg_a_lock.clone())
        .await
        .expect("Reconnect after unblock");
    assert!(matches!(restored, HandshakeOutcome::Established(_)));

    // ─────────────────────────────────────────────────────────────
    // Step 6: Flexible Consent Gate Approval by SAS PIN
    // ─────────────────────────────────────────────────────────────
    let dir_d = TempDir::new().expect("TempDir D");
    let id_d =
        NodeIdentity::load_or_create(dir_d.path().join("id_d.json"), Some("node-d".to_string()))
            .expect("Identity D");
    let reg_d_lock = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir_d.path().join("d_peers.json")).unwrap(),
    ));

    let _d_attempt = MeshClient::connect(&endpoint_b, &id_d, reg_d_lock).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let pending_for_d = server_b.list_pending().await;
    let item_d = pending_for_d
        .iter()
        .find(|p| p.candidate_peer.alias == "node-d")
        .expect("node-d in pending consent");

    // Approve using 7-char SAS code (e.g. "123-456")
    let approved_d = server_b
        .approve_consent_flexible(&item_d.sas_code, TrustTier::Observer)
        .await
        .expect("Approve D via SAS code");

    assert_eq!(approved_d.alias, "node-d");
    assert_eq!(approved_d.trust_tier, TrustTier::Observer);

    server_b.shutdown();
}
