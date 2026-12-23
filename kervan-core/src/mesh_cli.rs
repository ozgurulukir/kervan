//! The `kervan mesh` CLI surface — extracted verbatim from `main.rs`.
//!
//! This module intentionally exceeds the 300-line guideline: it is one
//! cohesive CLI surface — 15 subcommands sharing the RPC helper, the
//! offline `PeerRegistry` fallback, and exit discipline — with exactly
//! one caller at the mesh dispatch in `main`; splitting it would add a
//! module interface with zero reuse.

use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::IpcConnection;
use kervan_core::mesh::beacon_diagnostics::{sanitize_alias, sanitize_detail};
use std::path::Path;

/// Helper: try connecting to running daemon over IPC socket
async fn try_connect_daemon() -> Result<IpcConnection, RpcCallError> {
    let socket_path = crate::fixed_socket_path().ok_or_else(|| {
        RpcCallError::Unreachable("Could not resolve the daemon socket path".to_string())
    })?;
    let stream = kervan_core::team_cli::open_daemon_transport(&socket_path)
        .await
        .map_err(|e| RpcCallError::Unreachable(sanitize_detail(e)))?;
    let mut conn = IpcConnection::from_stream(stream);
    let init_params = serde_json::json!({
        "cwd": ".",
        "settings": {},
        "protocol_version": crate::IPC_PROTOCOL_VERSION,
        "shared_session_id": "mesh-cli"
    });
    conn.send_request("initialize", init_params, RequestId::Number(1))
        .await
        .map_err(|e| {
            RpcCallError::Unreachable(format!(
                "Failed to initialize IPC session: {}",
                sanitize_detail(e.to_string())
            ))
        })?;
    recv_rpc_reply(&mut conn, RequestId::Number(1), "initialize").await?;
    Ok(conn)
}

#[derive(Debug, PartialEq, Eq)]
enum RpcCallError {
    Unreachable(String),
    Rejected(String),
}

impl std::fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(m) | Self::Rejected(m) => f.write_str(m),
        }
    }
}

/// Pure per-frame verdict (#946); I/O/EOF `Unreachable` stays in the read loop.
#[derive(Debug, PartialEq)]
enum RpcMessageVerdict {
    Skip,
    Result(serde_json::Value),
    Rejected(String),
}

fn classify_rpc_message(msg: JsonRpcMessage, expected_id: &RequestId) -> RpcMessageVerdict {
    match msg {
        JsonRpcMessage::Notification(_) | JsonRpcMessage::Request(_) => RpcMessageVerdict::Skip,
        JsonRpcMessage::Response(resp) if resp.id == *expected_id => {
            RpcMessageVerdict::Result(resp.result)
        }
        JsonRpcMessage::ErrorResponse(err)
            if err.id.as_ref().is_none_or(|id| *id == *expected_id) =>
        {
            RpcMessageVerdict::Rejected(err.error.message)
        }
        _ => RpcMessageVerdict::Skip,
    }
}

/// Read past shared-connection broadcasts until the reply for `expected_id`
/// arrives (#946); only I/O errors/EOF mean `Unreachable` (offline fallback).
async fn recv_rpc_reply(
    conn: &mut IpcConnection,
    expected_id: RequestId,
    context: &str,
) -> Result<serde_json::Value, RpcCallError> {
    loop {
        let msg = conn.recv_message().await.map_err(|e| {
            RpcCallError::Unreachable(format!(
                "Failed to read {context} response: {}",
                sanitize_detail(e.to_string())
            ))
        })?;
        match classify_rpc_message(msg, &expected_id) {
            RpcMessageVerdict::Skip => continue,
            RpcMessageVerdict::Result(value) => return Ok(value),
            RpcMessageVerdict::Rejected(msg) => {
                return Err(RpcCallError::Rejected(sanitize_detail(msg)))
            }
        }
    }
}

/// Calls a daemon JSON-RPC method, keeping transport reachability distinct
/// from explicit daemon-side JSON-RPC rejections (#898).
async fn call_daemon_rpc(
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, RpcCallError> {
    let mut conn = try_connect_daemon().await?;
    conn.send_request(method, params, RequestId::Number(2))
        .await
        .map_err(|e| {
            RpcCallError::Unreachable(format!(
                "Failed to send {method} request: {}",
                sanitize_detail(e.to_string())
            ))
        })?;
    recv_rpc_reply(&mut conn, RequestId::Number(2), method).await
}

#[derive(Debug, PartialEq, Eq)]
enum RpcOutcome {
    Online(serde_json::Value),
    OfflineNote(String),
}

fn classify_rpc_fallback_with(
    res: Result<serde_json::Value, RpcCallError>,
    context: &str,
    fallback: &str,
) -> Result<RpcOutcome, String> {
    match res {
        Ok(val) => Ok(RpcOutcome::Online(val)),
        Err(RpcCallError::Unreachable(e)) => Ok(RpcOutcome::OfflineNote(format!(
            "Note: daemon not reachable ({}); {fallback} for {context}.",
            sanitize_detail(e)
        ))),
        Err(RpcCallError::Rejected(msg)) => Err(format!(
            "Daemon rejected {context}: {}",
            sanitize_detail(msg)
        )),
    }
}

fn classify_rpc_fallback(
    res: Result<serde_json::Value, RpcCallError>,
    context: &str,
) -> Result<RpcOutcome, String> {
    classify_rpc_fallback_with(res, context, "falling back to local registry")
}

/// `pair` never falls back to the local registry: its offline path uses a
/// direct `MeshClient` Noise XX handshake and only pins on success.
fn classify_rpc_fallback_direct(
    res: Result<serde_json::Value, RpcCallError>,
    context: &str,
) -> Result<RpcOutcome, String> {
    classify_rpc_fallback_with(res, context, "falling back to a direct peer handshake")
}

fn unreachable_or_exit(err: RpcCallError, context: &str) -> String {
    match err {
        RpcCallError::Unreachable(e) => sanitize_detail(e),
        RpcCallError::Rejected(msg) => {
            eprintln!("Daemon rejected {context}: {}", sanitize_detail(msg));
            std::process::exit(1);
        }
    }
}

fn rpc_or_offline(
    res: Result<serde_json::Value, RpcCallError>,
    context: &str,
) -> Option<serde_json::Value> {
    match classify_rpc_fallback(res, context) {
        Ok(RpcOutcome::Online(val)) => Some(val),
        Ok(RpcOutcome::OfflineNote(note)) => {
            eprintln!("{}", sanitize_detail(note));
            None
        }
        Err(msg) => {
            eprintln!("{}", sanitize_detail(msg));
            std::process::exit(1);
        }
    }
}

fn rpc_or_offline_direct(
    res: Result<serde_json::Value, RpcCallError>,
    context: &str,
) -> Option<serde_json::Value> {
    match classify_rpc_fallback_direct(res, context) {
        Ok(RpcOutcome::Online(val)) => Some(val),
        Ok(RpcOutcome::OfflineNote(note)) => {
            eprintln!("{}", sanitize_detail(note));
            None
        }
        Err(msg) => {
            eprintln!("{}", sanitize_detail(msg));
            std::process::exit(1);
        }
    }
}

use kervan_core::mesh::{
    has_yes_flag, is_endpoint_literal, mesh_positionals, parse_projects_flag, parse_tier_flag,
    resolve_pair_endpoint, DiscoveredPeer,
};

/// Displays the first-encounter candidate and its SAS PIN, then requires an
/// explicit operator confirmation before pinning (issue #412): pairing used
/// to auto-approve at worker tier with no SAS comparison. `--yes` skips the
/// interactive prompt for scripted flows.
fn confirm_pairing(alias: &str, urn: &str, public_key: &str, sas: &str, args: &[String]) -> bool {
    println!("\n=== FIRST ENCOUNTER CONSENT GATE ===");
    println!("Detected new Kervan peer on LAN / Remote host:");
    println!("  Alias:       {}", sanitize_alias(alias));
    println!("  Node URN:    {}", urn);
    println!("  Public Key:  {}", public_key);
    println!("  SAS PIN:     {}", sas);
    if has_yes_flag(args) {
        println!("--yes given: auto-confirming consent-gate approval.");
        return true;
    }
    eprint!("Verify this SAS PIN against the peer's display, then approve? [y/N] ");
    use std::io::Write as _;
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn print_rejections(rejections: &[kervan_core::mesh::BeaconRejectionSummary], label: &str) {
    if !rejections.is_empty() {
        println!("{label} ({}):", rejections.len());
        for r in rejections {
            println!(
                "  - {} ({}) [{} x{}]: {}",
                sanitize_alias(&r.alias),
                sanitize_detail(r.fingerprint.clone()),
                r.reason,
                r.count,
                sanitize_detail(r.detail.clone())
            );
        }
    }
}

fn print_peer_record(p: &kervan_core::mesh::MeshPeer) {
    let status_str = match p.trust_tier {
        kervan_core::mesh::TrustTier::Untrusted => "BLOCKED",
        _ => "Approved",
    };
    println!("  - Alias:      {}", sanitize_alias(&p.alias));
    println!("    URN:        {}", p.node_urn);
    println!("    Trust Tier: {:?} ({})", p.trust_tier, status_str);
    println!("    Endpoints:  {:?}", p.endpoints);
    println!(
        "    Projects:   {}",
        kervan_core::mesh::format_allowed_projects(&p.allowed_projects)
    );
    println!("    First Seen: {}", p.first_seen_at);
    println!("    Last Seen:  {}", p.last_seen_at);
}

async fn cmd_id(id_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    match call_daemon_rpc("meshStatus", serde_json::json!({})).await {
        Ok(resp) => {
            let s: kervan_core::mesh::MeshStatus = serde_json::from_value(resp)?;
            println!("Kervan Sovereign Node Identity (Live Daemon):\n  Node URN:   {}\n  Node ID:    {}\n  Alias:      {}", s.node_urn, s.node_id, sanitize_alias(&s.alias));
        }
        Err(err) => {
            let _ = unreachable_or_exit(err, "mesh id");
            let id = kervan_core::mesh::NodeIdentity::load_or_create(id_path, None)?;
            println!("Kervan Sovereign Node Identity (Daemon Offline):\n  Node URN:   {}\n  Node ID:    {}\n  Alias:      {}\n  Public Key: {}\n  Created At: {}", id.node_urn, id.node_id, sanitize_alias(&id.alias), id.public_key_base64, id.created_at);
        }
    }
    Ok(())
}

async fn cmd_status(id_path: &Path, peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    match call_daemon_rpc("meshStatus", serde_json::json!({})).await {
        Ok(resp) => {
            let s: kervan_core::mesh::MeshStatus = serde_json::from_value(resp)?;
            let disc = if s.discovery_enabled {
                "Enabled (mDNS/UDP)"
            } else {
                "Disabled"
            };
            if !s.server_running {
                println!(
                    "Kervan Distributed Fleet Mesh Status (Live Daemon):\n  Enabled:          false (mesh server not running)\n  Local Node:       {} ({})\n  Active Sessions:  {}\n  Pending Consent:  {}\n  Pinned Peers:     {}\n  Discovery:        {}\n  Discovered LAN:   {}",
                    sanitize_alias(&s.alias), s.node_urn, s.active_peer_count, s.pending_consent_count, s.pinned_peer_count, disc, s.discovered_peer_count
                );
            } else {
                println!(
                    "Kervan Distributed Fleet Mesh Status (Live Daemon):\n  Enabled:          {}\n  Local Node:       {} ({})\n  Listener:         {}:{}\n  Active Sessions:  {}\n  Pending Consent:  {}\n  Pinned Peers:     {}\n  Discovery:        {}\n  Discovered LAN:   {}\n  Bridge Active:    {}\n  Bridge Events:    {} fwd / {} recv",
                    s.enabled, sanitize_alias(&s.alias), s.node_urn, s.bind_addr.as_deref().unwrap_or("?"), s.listen_port.unwrap_or(0), s.active_peer_count, s.pending_consent_count, s.pinned_peer_count, disc, s.discovered_peer_count, s.bridge_active_peer_count, s.bridge_forwarded_event_count, s.bridge_received_event_count
                );
            }
            print_rejections(&s.beacon_rejections, "  Beacon Rejections");
        }
        Err(err) => {
            let note = unreachable_or_exit(err, "mesh status");
            let id = kervan_core::mesh::NodeIdentity::load_or_create(id_path, None)?;
            let reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
            println!(
                "Kervan Distributed Fleet Mesh Status (Daemon Offline):\n  Local Node:   {} ({})\n  Pinned Peers: {}\n  Identity:     {}\n  Registry:     {}\n  Note:         daemon not reachable ({}); start with 'kervan --daemon'",
                sanitize_alias(&id.alias), id.node_urn, sanitize_detail(note), reg.list_peers().len(), id_path.display(), peers_path.display()
            );
        }
    }
    Ok(())
}

async fn cmd_scan(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let no_probe = args.iter().any(|a| a == "--no-probe");
    let timeout_ms = args.windows(2).find_map(|w| {
        if w[0] == "--timeout" {
            w[1].parse::<u64>().ok()
        } else {
            None
        }
    });
    let payload = serde_json::json!({
        "probe": !no_probe,
        "timeout_ms": timeout_ms,
    });

    match call_daemon_rpc("meshScan", payload).await {
        Ok(resp) => {
            let rejections: Vec<kervan_core::mesh::BeaconRejectionSummary> = resp
                .get("rejections")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let val = if resp.is_array() {
                resp.clone()
            } else {
                resp.get("discovered").cloned().unwrap_or(resp.clone())
            };
            let items: Vec<kervan_core::mesh::DiscoveredPeer> = serde_json::from_value(val)?;
            let discovery_state = resp
                .get("discovery_state")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mesh_enabled = resp.get("mesh_enabled").and_then(|v| v.as_bool());
            if discovery_state == "disabled" {
                if mesh_enabled == Some(false) {
                    println!("Mesh is disabled (mesh.enabled=false in ~/.kervan/config.json) — discovery is not running.");
                    println!(
                        "Set mesh.enabled=true and restart the daemon to scan the local subnet."
                    );
                } else {
                    println!("Mesh discovery is disabled (discovery_enabled=false or discovery_mode=\"disabled\").");
                    println!("Enable discovery in ~/.kervan/config.json and restart the daemon to scan the local subnet.");
                }
            } else if discovery_state == "unavailable" {
                println!("Mesh discovery is unavailable in this daemon — the discovery service is not running.");
                println!("Check mesh.discovery_enabled / mesh.discovery_mode in ~/.kervan/config.json and restart the daemon.");
            } else if items.is_empty() {
                if rejections.is_empty() {
                    println!("No Kervan peers discovered on local network.");
                    println!("Ensure remote daemons have mesh enabled: 'mesh.enabled = true' in config.json.");
                } else {
                    println!("No active Kervan peers discovered on local network.");
                }
            } else {
                println!("Discovered Kervan Peers on LAN ({}):", items.len());
                let now = kervan_core::utils::time::now_secs();
                for p in &items {
                    let elapsed = now.saturating_sub(p.last_seen_at);
                    let status_str = if p.is_blocked {
                        "BLOCKED"
                    } else if p.is_pinned {
                        "Pinned (Trusted)"
                    } else {
                        "Discovered (First Encounter / Un-pinned)"
                    };
                    let reachability_str = match p.reachability {
                        kervan_core::mesh::ReachabilityStatus::VerifiedReachable => p
                            .reachable_endpoint
                            .as_ref()
                            .map(|ep| {
                                format!("Verified Reachable ({})", sanitize_detail(ep.clone()))
                            })
                            .unwrap_or_else(|| "Verified Reachable".to_string()),
                        kervan_core::mesh::ReachabilityStatus::Unreachable => {
                            "Unreachable (TCP probe failed)".to_string()
                        }
                        kervan_core::mesh::ReachabilityStatus::Unchecked => "Unchecked".to_string(),
                    };
                    println!("  - Alias:        {}", sanitize_alias(&p.alias));
                    println!("    Node URN:     {}", sanitize_detail(p.node_urn.clone()));
                    println!("    Endpoints:    {:?}", p.endpoints);
                    println!("    Reachability: {}", reachability_str);
                    if let Some(verified_at) = p.last_verified_at {
                        println!("    Last Probed:  {}s ago", now.saturating_sub(verified_at));
                    }
                    println!("    Capabilities: {:?}", p.capabilities);
                    println!("    Status:       {}", status_str);
                    println!("    Last Seen:    {}s ago", elapsed);
                }
                println!("\nPair with: kervan mesh pair <endpoint|alias>");
            }
            print_rejections(&rejections, "Rejected Discovery Beacons");
        }
        Err(err) => {
            let e = unreachable_or_exit(err, "mesh scan");
            println!("Kervan daemon is not reachable: {}", sanitize_detail(e));
            println!("Active zero-conf discovery runs as a background service inside the daemon.");
            println!("Start daemon with mesh enabled: kervan --daemon");
        }
    }
    Ok(())
}

async fn cmd_pending() -> Result<(), Box<dyn std::error::Error>> {
    match call_daemon_rpc("meshPending", serde_json::json!({})).await {
        Ok(resp) => {
            let val = if resp.is_array() {
                resp
            } else {
                resp.get("pending").cloned().unwrap_or(resp)
            };
            let items: Vec<kervan_core::mesh::PendingConsentItem> = serde_json::from_value(val)?;
            if items.is_empty() {
                println!("No pending connection requests at Consent Gate.");
            } else {
                println!("Pending Consent Gate Requests ({}):", items.len());
                let now = kervan_core::utils::time::now_secs();
                for item in &items {
                    let elapsed = now.saturating_sub(item.created_at);
                    println!(
                        "  - Alias:    {}",
                        sanitize_alias(&item.candidate_peer.alias)
                    );
                    println!("    Node URN: {}", item.candidate_peer.node_urn);
                    println!("    SAS PIN:  {}", item.sas_code);
                    println!("    From:     {}", item.remote_addr);
                    println!("    Waiting:  {}s ago", elapsed);
                }
                println!("\nApprove with: kervan mesh approve <pin|urn|alias> [--tier <tier>]\nReject with:  kervan mesh reject <pin|urn|alias>");
            }
        }
        Err(err) => {
            let e = unreachable_or_exit(err, "mesh pending");
            println!("Kervan daemon is not reachable: {}\nPending handshakes are held in memory by the running daemon.\nStart daemon with mesh enabled: kervan --daemon", sanitize_detail(e));
        }
    }
    Ok(())
}

async fn cmd_approve(args: &[String], peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let positional = mesh_positionals(&args[1..]);
    let target = positional.first().ok_or(
        "Usage: kervan mesh approve <pin|urn|alias> [--tier admin|director|worker|observer] [--projects <p1,p2|*|none>]",
    )?;
    let tier = parse_tier_flag(args)?;
    let projects = parse_projects_flag(args)?;
    let res = call_daemon_rpc(
        "meshApproveConsent",
        serde_json::json!({ "node_id": target, "tier": tier, "projects": projects }),
    )
    .await;
    if let Some(resp) = rpc_or_offline(res, "approve") {
        println!("✓ Candidate peer approved and pinned! Zero-touch reconnection active.");
        if let Ok(peer) =
            serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
        {
            println!("  Alias:      {}", sanitize_alias(&peer.alias));
            println!("  URN:        {}", peer.node_urn);
            println!("  Trust Tier: {:?}", peer.trust_tier);
            println!(
                "  Projects:   {}",
                kervan_core::mesh::format_allowed_projects(&peer.allowed_projects)
            );
        }
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        if let Some(mut peer) = reg.find_peer(target).cloned() {
            if let Some(t_str) = tier {
                peer.trust_tier = t_str
                    .parse::<kervan_core::mesh::TrustTier>()
                    .map_err(|e| format!("Invalid tier: {}", sanitize_detail(e.to_string())))?;
            }
            if let Some(projs) = projects {
                peer.allowed_projects = kervan_core::mesh::normalize_allowed_projects(projs);
            }
            reg.pin_peer(peer.clone())?;
            println!(
                "✓ Peer '{}' updated in registry (projects: {}).",
                sanitize_alias(&peer.alias),
                kervan_core::mesh::format_allowed_projects(&peer.allowed_projects)
            );
        } else {
            eprintln!(
                "Approval failed: peer '{}' not found in registry.",
                sanitize_detail(target.clone())
            );
            std::process::exit(1);
        }
    }
    Ok(())
}

async fn cmd_reject(args: &[String], peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target = args
        .get(1)
        .ok_or("Usage: kervan mesh reject <pin|urn|alias>")?;
    let res = call_daemon_rpc(
        "meshRejectConsent",
        serde_json::json!({ "node_id": target }),
    )
    .await;
    if rpc_or_offline(res, "reject").is_some() {
        println!(
            "✓ Pending candidate peer '{}' rejected and connection dropped.",
            sanitize_detail(target.clone())
        );
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        if let Some(id_found) = reg.find_peer_id(target) {
            reg.unpin_peer(&id_found)?;
            println!("✓ Removed peer from registry.");
        } else {
            eprintln!(
                "Rejection failed: peer '{}' not found in registry.",
                sanitize_detail(target.clone())
            );
            std::process::exit(1);
        }
    }
    Ok(())
}

async fn cmd_list(
    sub: &str,
    args: &[String],
    peers_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let is_approved_only = sub == "approved" || args.iter().any(|a| a == "--approved");
    let is_blocked_only = sub == "blocked" || args.iter().any(|a| a == "--blocked");
    let tier_filter = parse_tier_flag(args)?;

    let filter_str = if is_approved_only {
        Some("approved")
    } else if is_blocked_only {
        Some("blocked")
    } else {
        None
    };

    let res = call_daemon_rpc(
        "meshPeers",
        serde_json::json!({ "filter": filter_str, "tier": tier_filter }),
    )
    .await;
    let peers: Vec<kervan_core::mesh::MeshPeer> =
        if let Some(resp) = rpc_or_offline(res, "list peers") {
            let val = if resp.is_array() {
                resp
            } else {
                resp.get("peers").cloned().unwrap_or(resp)
            };
            serde_json::from_value(val)?
        } else {
            let reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
            let mut list = if is_approved_only {
                reg.list_approved()
            } else if is_blocked_only {
                reg.list_blocked()
            } else {
                reg.list_peers()
            };
            if let Some(ref t_str) = tier_filter {
                if let Ok(target_tier) = t_str.parse::<kervan_core::mesh::TrustTier>() {
                    list.retain(|p| p.trust_tier == target_tier);
                }
            }
            list
        };

    if peers.is_empty() {
        println!("No mesh peers found matching criteria.");
    } else {
        let title = if is_approved_only {
            "Approved Mesh Peers"
        } else if is_blocked_only {
            "Blocked Mesh Peers"
        } else {
            "Mesh Peers"
        };
        println!("{} ({}):", title, peers.len());
        for p in &peers {
            print_peer_record(p);
        }
    }
    Ok(())
}

async fn cmd_block(args: &[String], peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target = args
        .get(1)
        .ok_or("Usage: kervan mesh block <alias|urn|node_id>")?;
    let res = call_daemon_rpc("meshBlock", serde_json::json!({ "identifier": target })).await;
    if let Some(resp) = rpc_or_offline(res, "block") {
        if let Ok(peer) =
            serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
        {
            println!(
                "✓ Peer '{}' ({}) has been BLOCKED.",
                sanitize_alias(&peer.alias),
                peer.node_urn
            );
            println!("  Active sessions terminated. Future handshake attempts will fail closed.");
        } else {
            println!("✓ Peer '{}' blocked.", sanitize_detail(target.clone()));
        }
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        match reg.block_peer(target, None)? {
            Some(peer) => {
                println!(
                    "✓ Peer '{}' ({}) has been BLOCKED in registry.",
                    sanitize_alias(&peer.alias),
                    peer.node_urn
                );
                println!("  Future handshake attempts will fail closed.");
            }
            None => {
                eprintln!(
                    "Error: Peer '{}' not found in registry.",
                    sanitize_detail(target.clone())
                );
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn cmd_unblock(args: &[String], peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target = args.get(1).ok_or(
        "Usage: kervan mesh unblock <alias|urn|node_id> [--tier admin|director|worker|observer]",
    )?;
    let tier = parse_tier_flag(args)?;
    let res = call_daemon_rpc(
        "meshUnblock",
        serde_json::json!({ "identifier": target, "tier": tier }),
    )
    .await;
    if let Some(resp) = rpc_or_offline(res, "unblock") {
        if let Ok(peer) =
            serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
        {
            println!(
                "✓ Peer '{}' ({}) has been UNBLOCKED (Trust Tier: {:?}).",
                sanitize_alias(&peer.alias),
                peer.node_urn,
                peer.trust_tier
            );
        } else {
            println!("✓ Peer '{}' unblocked.", sanitize_detail(target.clone()));
        }
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        let target_tier = match tier.as_deref() {
            Some(s) => s
                .parse::<kervan_core::mesh::TrustTier>()
                .map_err(|e| format!("Invalid tier: {}", sanitize_detail(e.to_string())))?,
            None => kervan_core::mesh::TrustTier::Worker,
        };
        match reg.unblock_peer(target, target_tier)? {
            Some(peer) => {
                println!(
                    "✓ Peer '{}' ({}) has been UNBLOCKED in registry (Trust Tier: {:?}).",
                    sanitize_alias(&peer.alias),
                    peer.node_urn,
                    peer.trust_tier
                );
            }
            None => {
                eprintln!(
                    "Error: Peer '{}' not found in registry.",
                    sanitize_detail(target.clone())
                );
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn cmd_set_tier(
    args: &[String],
    peers_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let target = args
        .get(1)
        .ok_or("Usage: kervan mesh set-tier <alias|urn|node_id> <tier>")?;
    let tier_str = args
        .get(2)
        .ok_or("Usage: kervan mesh set-tier <alias|urn|node_id> <tier>")?;
    let res = call_daemon_rpc(
        "meshSetTier",
        serde_json::json!({ "identifier": target, "tier": tier_str }),
    )
    .await;
    if let Some(resp) = rpc_or_offline(res, "set-tier") {
        if let Ok(peer) =
            serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
        {
            println!(
                "✓ Peer '{}' trust tier updated to {:?}.",
                sanitize_alias(&peer.alias),
                peer.trust_tier
            );
        } else {
            println!(
                "✓ Peer '{}' tier updated to {}.",
                sanitize_detail(target.clone()),
                sanitize_detail(tier_str.clone())
            );
        }
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        let target_tier = tier_str
            .parse::<kervan_core::mesh::TrustTier>()
            .map_err(|e| format!("Invalid tier: {}", sanitize_detail(e.to_string())))?;
        match reg.set_tier(target, target_tier)? {
            Some(peer) => {
                println!(
                    "✓ Peer '{}' trust tier updated to {:?}.",
                    sanitize_alias(&peer.alias),
                    peer.trust_tier
                );
            }
            None => {
                eprintln!(
                    "Error: Peer '{}' not found in registry.",
                    sanitize_detail(target.clone())
                );
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn cmd_set_projects(
    args: &[String],
    peers_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let positional = mesh_positionals(&args[1..]);
    let target = positional
        .first()
        .ok_or("Usage: kervan mesh set-projects <alias|urn|node_id> <p1,p2|*|none|--clear>")?;
    let projects = if args.iter().any(|a| a == "--clear") {
        Vec::new()
    } else if positional.len() > 1 {
        kervan_core::mesh::parse_projects_value(&positional[1..].join(","))
    } else {
        return Err(
            "Usage: kervan mesh set-projects <alias|urn|node_id> <p1,p2|*|none|--clear>".into(),
        );
    };
    let peer: kervan_core::mesh::MeshPeer = match call_daemon_rpc(
        "meshSetProjects",
        serde_json::json!({ "identifier": target, "projects": projects }),
    )
    .await
    {
        Ok(resp) => serde_json::from_value(resp["peer"].clone())?,
        Err(e) => {
            let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
            match reg.set_projects(target, projects)? {
                Some(peer) => peer,
                None => {
                    eprintln!(
                        "Error updating projects ({}): Peer '{}' not found.",
                        sanitize_detail(e.to_string()),
                        sanitize_detail(target.clone())
                    );
                    std::process::exit(1);
                }
            }
        }
    };
    println!(
        "✓ Peer '{}' allowed projects set to: {}.",
        sanitize_alias(&peer.alias),
        kervan_core::mesh::format_allowed_projects(&peer.allowed_projects)
    );
    Ok(())
}

async fn cmd_remove(args: &[String], peers_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target = args
        .get(1)
        .ok_or("Usage: kervan mesh remove <alias|urn|node_id>")?;
    let res = call_daemon_rpc(
        "meshRemovePeer",
        serde_json::json!({ "identifier": target }),
    )
    .await;
    if rpc_or_offline(res, "remove").is_some() {
        println!(
            "✓ Peer '{}' unpinned and removed from registry. Next encounter will trigger Consent Gate.",
            sanitize_detail(target.clone())
        );
    } else {
        let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        if let Some(id_found) = reg.find_peer_id(target) {
            reg.unpin_peer(&id_found)?;
            println!(
            "✓ Peer '{}' unpinned and removed from registry. Next encounter will trigger Consent Gate.",
            sanitize_detail(target.clone())
        );
        } else {
            eprintln!(
                "Error: Peer '{}' not found in registry.",
                sanitize_detail(target.clone())
            );
            std::process::exit(1);
        }
    }
    Ok(())
}

async fn cmd_pair(
    args: &[String],
    id_path: &Path,
    peers_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let positional = mesh_positionals(&args[1..]);
    let target = positional
        .first()
        .ok_or("Usage: kervan mesh pair <host:port | alias>")?;

    // #1197: a node URN is an identifier, not a host:port literal; ambiguous
    // alias/ID matches are errors from the shared resolver, never first-match.
    let endpoint = if !is_endpoint_literal(target) {
        let scan = call_daemon_rpc("meshScan", serde_json::json!({ "probe": false })).await;
        // #946: rpc_or_offline fails loud on Rejected; only transport failure falls back.
        match rpc_or_offline_direct(scan, "pair alias resolution") {
            Some(resp) => {
                let items: Vec<DiscoveredPeer> = serde_json::from_value(resp["discovered"].clone())
                    .or_else(|_| serde_json::from_value(resp))
                    .unwrap_or_default();
                match resolve_pair_endpoint(&items, target) {
                    Ok(Some(ep)) => ep,
                    Ok(None) => target.clone(),
                    Err(err) => {
                        eprintln!("Error: {}", sanitize_detail(err));
                        std::process::exit(1);
                    }
                }
            }
            None => target.clone(),
        }
    } else {
        target.clone()
    };

    println!(
        "Initiating Noise XX handshake to {}...",
        sanitize_detail(endpoint.clone())
    );

    let daemon_paired = if let Some(resp) = rpc_or_offline_direct(
        call_daemon_rpc("meshPair", serde_json::json!({ "endpoint": endpoint })).await,
        "pair",
    ) {
        let status = resp["status"].as_str().unwrap_or("");
        if status == "established" {
            let alias = resp["peer"]["alias"].as_str().unwrap_or("unknown");
            let urn = resp["peer"]["node_urn"].as_str().unwrap_or("unknown");
            println!(
                "Already paired with trusted peer '{}' ({})",
                sanitize_alias(alias),
                urn
            );
            true
        } else if status == "pending_consent" {
            let cand = &resp["candidate_peer"];
            let alias = cand["alias"].as_str().unwrap_or("unknown");
            let urn = cand["node_urn"].as_str().unwrap_or("unknown");
            let pk = cand["public_key_base64"].as_str().unwrap_or("unknown");
            let sas = resp["sas_code"].as_str().unwrap_or("unknown");
            let node_id = cand["node_id"].as_str().unwrap_or("");

            if !confirm_pairing(alias, urn, pk, sas, args) {
                println!("Candidate left at the Consent Gate (not pinned).");
                println!("Approve later with: kervan mesh approve <pin|urn|alias> [--tier <tier>]");
                return Ok(());
            }

            let projects = parse_projects_flag(args)?;
            let tier = parse_tier_flag(args)?.unwrap_or_else(|| "worker".to_string());
            println!(
                "Pinning confirmed candidate peer as '{}' into daemon registry...",
                sanitize_detail(tier.clone())
            );
            match call_daemon_rpc(
                "meshApproveConsent",
                serde_json::json!({ "node_id": node_id, "tier": tier, "projects": projects }),
            )
            .await
            {
                Ok(_) => {
                    println!(
                        "Peer successfully pinned and verified! Zero-touch reconnection active."
                    );
                    true
                }
                Err(e) => {
                    eprintln!(
                        "Failed to pin peer via daemon: {}",
                        sanitize_detail(e.to_string())
                    );
                    std::process::exit(1);
                }
            }
        } else {
            false
        }
    } else {
        false
    };

    if !daemon_paired {
        let id = kervan_core::mesh::NodeIdentity::load_or_create(id_path, None)?;
        let reg = kervan_core::mesh::PeerRegistry::load_or_create(peers_path)?;
        let reg_lock = std::sync::Arc::new(tokio::sync::RwLock::new(reg));

        match kervan_core::mesh::MeshClient::connect(&endpoint, &id, reg_lock.clone()).await {
            Ok(kervan_core::mesh::HandshakeOutcome::Established(session)) => {
                println!(
                    "Already paired with trusted peer '{}' ({})",
                    sanitize_alias(&session.remote_peer.alias),
                    session.remote_peer.node_urn
                );
            }
            Ok(kervan_core::mesh::HandshakeOutcome::Quarantined {
                mut candidate_peer,
                sas_code,
                ..
            }) => {
                if !confirm_pairing(
                    &candidate_peer.alias,
                    &candidate_peer.node_urn,
                    &candidate_peer.public_key_base64,
                    &sas_code,
                    args,
                ) {
                    // Offline ad-hoc dial (daemon unreachable): nothing was
                    // recorded anywhere durable — there is no later
                    // approvable candidate, so do NOT print an approve hint
                    // that would fail with "not found" (#1300 M2 review).
                    // The candidate remains approvable only in the other
                    // node's own Consent Gate, by that node's operator.
                    println!("Candidate NOT pinned (nothing recorded locally).");
                    println!(
                        "To pair later, re-run `kervan mesh pair <endpoint>` with the daemon running and mesh enabled, then approve with `kervan mesh approve <pin|urn|alias>`."
                    );
                    return Ok(());
                }
                if let Some(tier_str) = parse_tier_flag(args)? {
                    candidate_peer.trust_tier = tier_str
                        .parse::<kervan_core::mesh::TrustTier>()
                        .map_err(|e| format!("Invalid tier: {}", sanitize_detail(e.to_string())))?;
                }
                if let Some(projs) = parse_projects_flag(args)? {
                    candidate_peer.allowed_projects =
                        kervan_core::mesh::normalize_allowed_projects(projs);
                }
                println!(
                    "Pinning confirmed candidate peer ({:?}, projects: {}) into {}...",
                    candidate_peer.trust_tier,
                    kervan_core::mesh::format_allowed_projects(&candidate_peer.allowed_projects),
                    peers_path.display()
                );
                let mut r = reg_lock.write().await;
                r.pin_peer(candidate_peer)?;
                println!("Peer successfully pinned and verified! Zero-touch reconnection active.");
            }
            Err(e) => {
                eprintln!(
                    "Failed to connect and pair with {}: {}",
                    sanitize_detail(endpoint.clone()),
                    sanitize_detail(e.to_string())
                );
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn cmd_help() {
    println!(
        "Kervan Distributed Fleet Mesh Management:\n\n\
USAGE:\n    kervan mesh <SUBCOMMAND> [OPTIONS]\n\n\
SUBCOMMANDS:\n    \
id                           Show local sovereign node identity and public key\n    \
status                       Show mesh transport listener status and peer stats\n    \
scan [opts]                  Scan LAN for peers (--no-probe, --timeout <ms>)\n    \
pending                      List requests awaiting Consent Gate approval\n    \
approve <pin|urn|alias>      Approve pending peer (--tier admin|director|worker|observer, --projects p1,p2|*)\n    \
reject <pin|urn|alias>       Reject and disconnect pending candidate peer\n    \
peers [options]              List pinned peers (--approved, --blocked, --tier <tier>)\n    \
approved                     List approved peers only\n    \
blocked                      List blocked/untrusted peers only\n    \
block <alias|urn|id>         Revoke trust, sever session, block peer\n    \
unblock <alias|urn|id>       Restore trust (--tier admin|director|worker|observer)\n    \
set-tier <alias|urn|id> <t>  Change peer trust tier\n    \
set-projects <id> <projs>    Scope peer allowed projects (p1,p2, *, none/--clear)\n    \
remove <alias|urn|id>        Unpin peer from registry\n    \
pair <host:port|alias>       Outbound Noise XX pairing (--yes skips confirmation; --tier, --projects)\n    \
help                         Show this help menu"
    );
}

/// Handles CLI mesh operations:
/// `kervan mesh id`, `status`, `pending`, `approve`, `reject`, `peers`, `approved`, `blocked`,
/// `block`, `unblock`, `set-tier`, `remove`, `pair`.
pub(crate) async fn handle_mesh_cli(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    let state_dir = kervan_core::mesh::resolve_mesh_state_dir(None);
    let (id_path, peers_path) = kervan_core::mesh::mesh_state_paths(&state_dir);

    match sub {
        "id" => cmd_id(&id_path).await?,
        "status" => cmd_status(&id_path, &peers_path).await?,
        "scan" => cmd_scan(args).await?,
        "pending" => cmd_pending().await?,
        "approve" => cmd_approve(args, &peers_path).await?,
        "reject" => cmd_reject(args, &peers_path).await?,
        "peers" | "list" | "approved" | "blocked" => cmd_list(sub, args, &peers_path).await?,
        "block" => cmd_block(args, &peers_path).await?,
        "unblock" => cmd_unblock(args, &peers_path).await?,
        "set-tier" => cmd_set_tier(args, &peers_path).await?,
        "set-projects" => cmd_set_projects(args, &peers_path).await?,
        "remove" | "unpair" => cmd_remove(args, &peers_path).await?,
        "pair" => cmd_pair(args, &id_path, &peers_path).await?,
        "help" | "--help" | "-h" => cmd_help(),
        other => {
            eprintln!(
                "Unknown mesh subcommand: '{}'. Run 'kervan mesh help' for available subcommands.",
                sanitize_detail(other.to_string())
            );
            std::process::exit(1);
        }
    }
    Ok(())
}
#[cfg(test)]
#[path = "mesh_cli_tests.rs"]
mod tests;
