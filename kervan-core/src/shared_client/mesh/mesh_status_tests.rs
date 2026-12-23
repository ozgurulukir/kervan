//! Pins the #1299/#1300 no-server wire contract: with no mesh server /
//! discovery service running, status must not advertise an unbound socket
//! and scan must say "disabled"/"unavailable" instead of an empty result.
use super::*;

fn disabled_status() -> MeshStatus {
    MeshStatus {
        enabled: false,
        node_id: "node-x".to_string(),
        node_urn: "urn:kervan:node:x".to_string(),
        alias: "x".to_string(),
        bind_addr: None,
        listen_port: None,
        server_running: false,
        discovery_running: false,
        active_peer_count: 0,
        pending_consent_count: 0,
        pinned_peer_count: 0,
        discovery_enabled: false,
        discovered_peer_count: 0,
        bridge_active_peer_count: 0,
        bridge_forwarded_event_count: 0,
        bridge_received_event_count: 0,
        pending_tool_consents: Vec::new(),
        beacon_rejections: Vec::new(),
    }
}

#[test]
fn mesh_status_disabled_omits_unbound_socket() {
    let status = disabled_status();
    let value = serde_json::json!(status);
    assert_eq!(value["enabled"], false);
    assert_eq!(value["server_running"], false);
    assert_eq!(value["discovery_running"], false);
    assert_eq!(value["discovery_enabled"], false);
    assert!(value.get("bind_addr").is_none(), "wire: {value}");
    assert!(value.get("listen_port").is_none(), "wire: {value}");
}

#[test]
fn mesh_status_enabled_carries_bound_socket() {
    let mut status = disabled_status();
    status.enabled = true;
    status.server_running = true;
    status.discovery_running = true;
    status.discovery_enabled = true;
    status.bind_addr = Some("127.0.0.1".to_string());
    status.listen_port = Some(4242);
    let value = serde_json::json!(status);
    assert_eq!(value["enabled"], true);
    assert_eq!(value["server_running"], true);
    assert_eq!(value["discovery_running"], true);
    assert_eq!(value["bind_addr"], "127.0.0.1");
    assert_eq!(value["listen_port"], 4242);
}
