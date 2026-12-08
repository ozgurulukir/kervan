// Hermetic regression tests for issue #914:
// - Skew rejection reports `BeaconRejectionReason::Skew` with delta
// - Pre-v3 canonical signatures and mismatched `proto` report `Format`
// - Forged signatures report `Signature` and fail closed
// - Bounded per-alias rejection counters surface via `Discovery` without secrets

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use kervan_core::mesh::beacon::canonical_beacon_msg;
use kervan_core::mesh::discovery::beacon_port;
use kervan_core::mesh::{
    BeaconRejectionReason, DiscoveryBeaconPayload, MeshDiscoveryManager, NodeIdentity,
    PeerRegistry, BEACON_WIRE_PROTO,
};
use kervan_core::utils::time::now_secs;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::RwLock;

#[test]
fn t_beacon_port_falls_back_to_config() {
    assert_eq!(beacon_port(8443, None), 8443);
}

#[test]
fn t_beacon_port_prefers_actual_bound() {
    assert_eq!(beacon_port(8443, Some(9999)), 9999);
}

#[test]
fn t_beacon_port_ephemeral_config_announces_actual() {
    assert_eq!(beacon_port(0, Some(41234)), 41234);
}

#[test]
fn beacon_clock_skew_reports_skew_with_delta() {
    let id = NodeIdentity::generate(Some("skewed-node".to_string()));
    let ts = now_secs().saturating_sub(300);
    let canonical = canonical_beacon_msg(&id.node_id, &id.alias, 7100, ts, &[]);
    let sig = id.sign(canonical.as_bytes()).expect("sign");
    let beacon = DiscoveryBeaconPayload {
        v: 1,
        proto: Some(BEACON_WIRE_PROTO),
        node_id: id.node_id,
        node_urn: id.node_urn,
        alias: id.alias,
        port: 7100,
        caps: vec![],
        ts,
        sig: BASE64.encode(sig),
    };
    let err = beacon
        .verify_detailed(Some(120))
        .expect_err("skewed beacon must be rejected");
    assert_eq!(err.reason, BeaconRejectionReason::Skew);
    assert!(
        err.detail.contains("300s") || err.detail.contains("301s"),
        "{}",
        err.detail
    );
}

#[test]
fn beacon_pre_v3_wire_format_and_legacy_proto_report_format() {
    let id = NodeIdentity::generate(Some("legacy-node".to_string()));
    let ts = now_secs();

    // 1. Pre-v3 canonical string without `proto` TXT/UDP key (v2 alias-bound).
    let v2_msg = format!(
        "kervan:mesh:beacon:v2:{}:{}:7100:{}",
        id.node_id, id.alias, ts
    );
    let sig_v2 = id.sign(v2_msg.as_bytes()).expect("sign v2");
    let legacy_beacon = DiscoveryBeaconPayload {
        v: 1,
        proto: None,
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: id.alias.clone(),
        port: 7100,
        caps: vec![],
        ts,
        sig: BASE64.encode(sig_v2),
    };
    let err = legacy_beacon
        .verify_detailed(Some(120))
        .expect_err("legacy v2 beacon must be rejected");
    assert_eq!(err.reason, BeaconRejectionReason::Format);
    assert!(
        err.detail.contains("v2") && err.detail.contains("v3"),
        "{}",
        err.detail
    );

    // 2. Explicit old `proto: Some(2)`.
    let explicit_v2 = DiscoveryBeaconPayload {
        proto: Some(2),
        ..legacy_beacon
    };
    let err2 = explicit_v2
        .verify_detailed(Some(120))
        .expect_err("proto 2 rejected");
    assert_eq!(err2.reason, BeaconRejectionReason::Format);
    assert!(
        err2.detail.contains("v2") && err2.detail.contains("v3"),
        "{}",
        err2.detail
    );
}

#[test]
fn forged_beacon_signature_reports_signature_and_fails_closed() {
    let id = NodeIdentity::generate(Some("honest".to_string()));
    let other = NodeIdentity::generate(Some("forger".to_string()));
    let ts = now_secs();
    let msg = canonical_beacon_msg(&id.node_id, &id.alias, 7100, ts, &[]);
    let bad_sig = other.sign(msg.as_bytes()).expect("sign");

    let forged = DiscoveryBeaconPayload {
        v: 1,
        proto: Some(BEACON_WIRE_PROTO),
        node_id: id.node_id,
        node_urn: id.node_urn,
        alias: id.alias,
        port: 7100,
        caps: vec![],
        ts,
        sig: BASE64.encode(bad_sig),
    };
    let err = forged
        .verify_detailed(Some(120))
        .expect_err("forged rejected");
    assert_eq!(err.reason, BeaconRejectionReason::Signature);
}

#[tokio::test]
async fn discovery_manager_tracks_rejection_counts_without_accepting() {
    let dir = TempDir::new().expect("dir");
    let local_id = NodeIdentity::generate(Some("local".to_string()));
    let peer_id = NodeIdentity::generate(Some("remote-skew".to_string()));
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
    ));
    let cfg = kervan_core::config::MeshConfig {
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let mgr = MeshDiscoveryManager::start(local_id, cfg, reg, None)
        .await
        .expect("disabled discovery mgr");

    let mut skewed = DiscoveryBeaconPayload::create(&peer_id, 7100, &[]).expect("beacon");
    skewed.ts = now_secs().saturating_sub(340);

    assert!(
        !mgr.verify_and_record_beacon(&skewed, Some(120), "mDNS")
            .await
    );
    assert!(
        !mgr.verify_and_record_beacon(&skewed, Some(120), "mDNS")
            .await
    );
    assert!(mgr.list_discovered().await.is_empty());

    let rejections = mgr.list_rejections().await;
    assert_eq!(rejections.len(), 1);
    assert_eq!(rejections[0].alias, "remote-skew");
    assert_eq!(rejections[0].reason, BeaconRejectionReason::Skew);
    assert_eq!(rejections[0].count, 2);
    assert_eq!(rejections[0].fingerprint, peer_id.node_id[..12]);
}
