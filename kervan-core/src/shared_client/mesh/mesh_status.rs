// Mesh status / peer listing / scan RPC handlers (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mesh_status(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let cfg = shared.config().mesh;
    let (id_path, peers_path) = get_state_paths(shared);

    let identity = NodeIdentity::load_or_create(&id_path, cfg.node_alias.clone()).ok();
    let peers = PeerRegistry::load_or_create(&peers_path).ok();

    if let Some(srv) = shared.mesh_server() {
        refresh_registry(&srv.state.registry).await;
    }

    let (node_id, node_urn, alias) = if let Some(srv) = shared.mesh_server() {
        (
            srv.state.identity.node_id.clone(),
            srv.state.identity.node_urn.clone(),
            srv.state.identity.alias.clone(),
        )
    } else {
        match identity {
            Some(ref id) => (id.node_id.clone(), id.node_urn.clone(), id.alias.clone()),
            None => (
                "".to_string(),
                "".to_string(),
                cfg.node_alias
                    .unwrap_or_else(|| "uninitialized".to_string()),
            ),
        }
    };

    let pinned_peer_count = if let Some(srv) = shared.mesh_server() {
        srv.state.registry.read().await.list_peers().len()
    } else {
        peers.map(|p| p.list_peers().len()).unwrap_or(0)
    };

    let (active_peer_count, pending_consent_count) = if let Some(srv) = shared.mesh_server() {
        let active = srv.list_active_peers().await.len();
        let pending = srv.list_pending().await.len();
        (active, pending)
    } else {
        (0, 0)
    };

    // #1299: `discovery_enabled`/`discovery_running` reflect reality — a
    // RUNNING discovery service, not handle presence. `MeshDiscoveryManager`
    // ::start still constructs a stopped handle for `discovery_enabled=false`
    // OR `discovery_mode="disabled"`, so gate on `is_running()` (M1 review).
    let (discovery_enabled, discovered_peer_count, beacon_rejections) =
        if let Some(disc) = shared.mesh_discovery() {
            (
                disc.is_running(),
                disc.list_discovered().await.len(),
                disc.list_rejections().await,
            )
        } else {
            (false, 0, Vec::new())
        };
    let discovery_running = discovery_enabled;

    let (bridge_active, bridge_fwd, bridge_recv) = if let Some(bridge) = shared.mesh_bridge() {
        let (active, fwd, recv) = bridge.stats().await;
        (active, fwd as u64, recv as u64)
    } else {
        (0, 0, 0)
    };

    // Elevated inbound executions awaiting operator consent (#636), read
    // through the router's consent gate when the daemon runs one.
    let pending_tool_consents = if let Some(srv) = shared.mesh_server() {
        let router = srv.state.stream_router.read().await.clone();
        match router {
            Some(router) => match router.consent_gate().await {
                Some(gate) => gate.list_pending().await,
                None => Vec::new(),
            },
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    // #1299: `enabled` mirrors whether a transport server is actually
    // running — not the `mesh.enabled` config flag, which only states
    // intent (it stays false here only when the daemon was started with
    // mesh off, which is exactly the reported case).
    let server_running = shared.mesh_server().is_some();
    let enabled = server_running;
    // Never advertise an unbound socket as listening: without a live
    // server the configured bind/port describe intent, not a socket.
    let (bind_addr, listen_port) = match shared.mesh_server() {
        Some(srv) => (
            Some(srv.local_addr.ip().to_string()),
            Some(srv.local_addr.port()),
        ),
        None => (None, None),
    };

    let status = MeshStatus {
        enabled,
        node_id,
        node_urn,
        alias,
        bind_addr,
        listen_port,
        server_running,
        discovery_running,
        active_peer_count,
        pending_consent_count,
        pinned_peer_count,
        discovery_enabled,
        discovered_peer_count,
        bridge_active_peer_count: bridge_active,
        bridge_forwarded_event_count: bridge_fwd,
        bridge_received_event_count: bridge_recv,
        pending_tool_consents,
        beacon_rejections,
    };

    let mut guard = writer.lock().await;
    super::log_send(guard.send_response(id, json!(status)).await);
}

pub(crate) async fn scm_mesh_peers(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    filter: Option<String>,
    tier: Option<String>,
) {
    let peers = if let Some(srv) = shared.mesh_server() {
        refresh_registry(&srv.state.registry).await;
        let reg = srv.state.registry.read().await;
        let mut list = match filter.as_deref() {
            Some("approved") => reg.list_approved(),
            Some("blocked") => reg.list_blocked(),
            _ => reg.list_peers(),
        };
        if let Some(ref t_str) = tier {
            if let Ok(target_tier) = t_str.parse::<TrustTier>() {
                list.retain(|p| p.trust_tier == target_tier);
            }
        }
        list
    } else {
        let (_, peers_path) = get_state_paths(shared);
        match PeerRegistry::load_or_create(&peers_path) {
            Ok(reg) => {
                let mut list = match filter.as_deref() {
                    Some("approved") => reg.list_approved(),
                    Some("blocked") => reg.list_blocked(),
                    _ => reg.list_peers(),
                };
                if let Some(ref t_str) = tier {
                    if let Ok(target_tier) = t_str.parse::<TrustTier>() {
                        list.retain(|p| p.trust_tier == target_tier);
                    }
                }
                list
            }
            Err(_) => Vec::new(),
        }
    };

    let mut guard = writer.lock().await;
    super::log_send(guard.send_response(id, json!({ "peers": peers })).await);
}

pub(crate) async fn scm_mesh_pending(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let pending = if let Some(srv) = shared.mesh_server() {
        srv.list_pending().await
    } else {
        Vec::new()
    };

    let mut guard = writer.lock().await;
    super::log_send(guard.send_response(id, json!({ "pending": pending })).await);
}

pub(crate) async fn scm_mesh_scan(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    probe: Option<bool>,
    timeout_ms: Option<u64>,
) {
    let should_probe = probe.unwrap_or(true);
    // #1299: distinguish "discovery is not running" from "discovery ran
    // and found nothing" — an empty scan must never again read as proof
    // that the subnet was actually scanned.
    let mesh_cfg = shared.config().mesh;
    let (discovered, rejections, discovery_state) =
        if let Some(disc) = shared.mesh_discovery().filter(|d| d.is_running()) {
            (
                disc.scan_with_probe(should_probe, timeout_ms).await,
                disc.list_rejections().await,
                "available",
            )
        } else if !mesh_cfg.enabled
            || !mesh_cfg.discovery_enabled
            || mesh_cfg.discovery_mode == "disabled"
        {
            // Discovery was never started (mesh off, flag off, or mode
            // "disabled") — say so honestly instead of "ran, found
            // nothing". A constructed-but-stopped discovery handle is
            // filtered out by `is_running()` above (M1 review).
            (Vec::new(), Vec::new(), "disabled")
        } else {
            (Vec::new(), Vec::new(), "unavailable")
        };

    let mesh_enabled = shared.mesh_server().is_some();
    let mut guard = writer.lock().await;
    super::log_send(
        guard
            .send_response(
                id,
                json!({
                    "discovered": discovered,
                    "rejections": rejections,
                    "discovery_state": discovery_state,
                    "mesh_enabled": mesh_enabled,
                }),
            )
            .await,
    );
}
