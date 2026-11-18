//! The `kervan mesh` CLI surface — extracted verbatim from `main.rs`.
//!
//! This module intentionally exceeds the 300-line guideline: it is one
//! cohesive CLI surface — 15 subcommands sharing the RPC helper, the
//! offline `PeerRegistry` fallback, and exit discipline — with exactly
//! one caller at the mesh dispatch in `main`; splitting it would add a
//! module interface with zero reuse.

use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::IpcConnection;

/// Helper: try connecting to running daemon over IPC socket
async fn try_connect_daemon() -> Option<IpcConnection> {
    let socket_path = crate::fixed_socket_path()?;
    if !socket_path.exists() {
        return None;
    }
    let stream = kervan_core::platform::ipc::connect(&socket_path)
        .await
        .ok()?;
    let mut conn = IpcConnection::from_stream(stream);
    let init_params = serde_json::json!({
        "cwd": ".",
        "settings": {},
        "protocol_version": crate::IPC_PROTOCOL_VERSION,
        "shared_session_id": "mesh-cli"
    });
    conn.send_request("initialize", init_params, RequestId::Number(1))
        .await
        .ok()?;
    match conn.recv_message().await.ok()? {
        JsonRpcMessage::Response(_) => Some(conn),
        _ => None,
    }
}

/// Helper: call JSON-RPC method on running daemon
async fn call_daemon_rpc(
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut conn = try_connect_daemon()
        .await
        .ok_or_else(|| "Kervan daemon is not running".to_string())?;
    conn.send_request(method, params, RequestId::Number(2))
        .await
        .map_err(|e| format!("Failed to send {method} request: {e}"))?;
    match conn.recv_message().await {
        Ok(JsonRpcMessage::Response(resp)) => Ok(resp.result),
        Ok(JsonRpcMessage::ErrorResponse(err)) => Err(err.error.message),
        Ok(_) => Err("Unexpected response type from daemon".to_string()),
        Err(e) => Err(format!("IPC receive error: {e}")),
    }
}

fn parse_tier_flag(args: &[String]) -> Option<String> {
    for (i, arg) in args.iter().enumerate() {
        if arg == "--tier" {
            return args.get(i + 1).cloned();
        } else if let Some(stripped) = arg.strip_prefix("--tier=") {
            return Some(stripped.to_string());
        }
    }
    None
}

fn has_yes_flag(args: &[String]) -> bool {
    args.iter()
        .any(|a| a == "--yes" || a == "-y" || a == "--force")
}

/// Displays the first-encounter candidate and its SAS PIN, then requires an
/// explicit operator confirmation before pinning (issue #412): pairing used
/// to auto-approve at worker tier with no SAS comparison. `--yes` skips the
/// interactive prompt for scripted flows.
fn confirm_pairing(alias: &str, urn: &str, public_key: &str, sas: &str, args: &[String]) -> bool {
    println!("\n=== FIRST ENCOUNTER CONSENT GATE ===");
    println!("Detected new Kervan peer on LAN / Remote host:");
    println!("  Alias:       {}", alias);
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

fn print_peer_record(p: &kervan_core::mesh::MeshPeer) {
    let status_str = match p.trust_tier {
        kervan_core::mesh::TrustTier::Untrusted => "BLOCKED",
        _ => "Approved",
    };
    println!("  - Alias:      {}", p.alias);
    println!("    URN:        {}", p.node_urn);
    println!("    Trust Tier: {:?} ({})", p.trust_tier, status_str);
    println!("    Endpoints:  {:?}", p.endpoints);
    println!("    First Seen: {}", p.first_seen_at);
    println!("    Last Seen:  {}", p.last_seen_at);
}

/// Handles CLI mesh operations:
/// `kervan mesh id`, `status`, `pending`, `approve`, `reject`, `peers`, `approved`, `blocked`,
/// `block`, `unblock`, `set-tier`, `remove`, `pair`.
pub(crate) async fn handle_mesh_cli(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    let state_dir = kervan_core::mesh::resolve_mesh_state_dir(None);
    let (id_path, peers_path) = kervan_core::mesh::mesh_state_paths(&state_dir);

    match sub {
        "id" => {
            if let Ok(resp) = call_daemon_rpc("meshStatus", serde_json::json!({})).await {
                let status: kervan_core::mesh::MeshStatus = serde_json::from_value(resp)?;
                println!("Kervan Sovereign Node Identity (Live Daemon):");
                println!("  Node URN:   {}", status.node_urn);
                println!("  Node ID:    {}", status.node_id);
                println!("  Alias:      {}", status.alias);
            } else {
                let id = kervan_core::mesh::NodeIdentity::load_or_create(&id_path, None)?;
                println!("Kervan Sovereign Node Identity (Daemon Offline):");
                println!("  Node URN:   {}", id.node_urn);
                println!("  Node ID:    {}", id.node_id);
                println!("  Alias:      {}", id.alias);
                println!("  Public Key: {}", id.public_key_base64);
                println!("  Created At: {}", id.created_at);
            }
        }

        "status" => {
            if let Ok(resp) = call_daemon_rpc("meshStatus", serde_json::json!({})).await {
                let status: kervan_core::mesh::MeshStatus = serde_json::from_value(resp)?;
                println!("Kervan Distributed Fleet Mesh Status (Live Daemon):");
                println!("  Enabled:          {}", status.enabled);
                println!("  Local Node:       {} ({})", status.alias, status.node_urn);
                println!(
                    "  Listener:         {}:{}",
                    status.bind_addr, status.listen_port
                );
                println!("  Active Sessions:  {}", status.active_peer_count);
                println!("  Pending Consent:  {}", status.pending_consent_count);
                println!("  Pinned Peers:     {}", status.pinned_peer_count);
                println!(
                    "  Discovery:        {}",
                    if status.discovery_enabled {
                        "Enabled (mDNS/UDP)"
                    } else {
                        "Disabled"
                    }
                );
                println!("  Discovered LAN:   {}", status.discovered_peer_count);
                println!("  Bridge Active:    {}", status.bridge_active_peer_count);
                println!(
                    "  Bridge Events:    {} fwd / {} recv",
                    status.bridge_forwarded_event_count, status.bridge_received_event_count
                );
            } else {
                let id = kervan_core::mesh::NodeIdentity::load_or_create(&id_path, None)?;
                let reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                println!("Kervan Distributed Fleet Mesh Status (Daemon Offline):");
                println!("  Local Node:   {} ({})", id.alias, id.node_urn);
                println!("  Pinned Peers: {}", reg.list_peers().len());
                println!("  Identity:     {}", id_path.display());
                println!("  Registry:     {}", peers_path.display());
                println!("  Note:         Live daemon not running; start with 'kervan --daemon'");
            }
        }

        "scan" => {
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
                    let val = if resp.is_array() {
                        resp
                    } else {
                        resp.get("discovered").cloned().unwrap_or(resp)
                    };
                    let items: Vec<kervan_core::mesh::DiscoveredPeer> =
                        serde_json::from_value(val)?;
                    if items.is_empty() {
                        println!("No Kervan peers discovered on local network.");
                        println!("Ensure remote daemons have mesh enabled: 'mesh.enabled = true' in config.json.");
                    } else {
                        println!("Discovered Kervan Peers on LAN ({}):", items.len());
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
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
                                kervan_core::mesh::ReachabilityStatus::VerifiedReachable => {
                                    if let Some(ref ep) = p.reachable_endpoint {
                                        format!("Verified Reachable ({ep})")
                                    } else {
                                        "Verified Reachable".to_string()
                                    }
                                }
                                kervan_core::mesh::ReachabilityStatus::Unreachable => {
                                    "Unreachable (TCP probe failed)".to_string()
                                }
                                kervan_core::mesh::ReachabilityStatus::Unchecked => {
                                    "Unchecked".to_string()
                                }
                            };
                            println!("  - Alias:        {}", p.alias);
                            println!("    Node URN:     {}", p.node_urn);
                            println!("    Endpoints:    {:?}", p.endpoints);
                            println!("    Reachability: {}", reachability_str);
                            if let Some(verified_at) = p.last_verified_at {
                                let v_elapsed = now.saturating_sub(verified_at);
                                println!("    Last Probed:  {}s ago", v_elapsed);
                            }
                            println!("    Capabilities: {:?}", p.capabilities);
                            println!("    Status:       {}", status_str);
                            println!("    Last Seen:    {}s ago", elapsed);
                        }
                        println!("\nPair with: kervan mesh pair <endpoint|alias>");
                    }
                }
                Err(_) => {
                    println!("Kervan daemon is not running.");
                    println!(
                        "Active zero-conf discovery runs as a background service inside the daemon."
                    );
                    println!("Start daemon with mesh enabled: kervan --daemon");
                }
            }
        }

        "pending" => match call_daemon_rpc("meshPending", serde_json::json!({})).await {
            Ok(resp) => {
                let val = if resp.is_array() {
                    resp
                } else {
                    resp.get("pending").cloned().unwrap_or(resp)
                };
                let items: Vec<kervan_core::mesh::PendingConsentItem> =
                    serde_json::from_value(val)?;
                if items.is_empty() {
                    println!("No pending connection requests at Consent Gate.");
                } else {
                    println!("Pending Consent Gate Requests ({}):", items.len());
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    for item in &items {
                        let elapsed = now.saturating_sub(item.created_at);
                        println!("  - Alias:    {}", item.candidate_peer.alias);
                        println!("    Node URN: {}", item.candidate_peer.node_urn);
                        println!("    SAS PIN:  {}", item.sas_code);
                        println!("    From:     {}", item.remote_addr);
                        println!("    Waiting:  {}s ago", elapsed);
                    }
                    println!("\nApprove with: kervan mesh approve <pin|urn|alias> [--tier <tier>]");
                    println!("Reject with:  kervan mesh reject <pin|urn|alias>");
                }
            }
            Err(_) => {
                println!("Kervan daemon is not running.");
                println!("Pending handshakes are held in memory by the running daemon.");
                println!("Start daemon with mesh enabled: kervan --daemon");
            }
        },

        "approve" => {
            let target = args.get(1).ok_or("Usage: kervan mesh approve <pin|urn|alias> [--tier admin|director|worker|observer]")?;
            let tier = parse_tier_flag(args);
            match call_daemon_rpc(
                "meshApproveConsent",
                serde_json::json!({ "node_id": target, "tier": tier }),
            )
            .await
            {
                Ok(resp) => {
                    println!(
                        "✓ Candidate peer approved and pinned! Zero-touch reconnection active."
                    );
                    if let Ok(peer) =
                        serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
                    {
                        println!("  Alias:      {}", peer.alias);
                        println!("  URN:        {}", peer.node_urn);
                        println!("  Trust Tier: {:?}", peer.trust_tier);
                    }
                }
                Err(e) => {
                    // Try offline fallback on mesh_peers.json
                    let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                    if let Some(mut peer) = reg.find_peer(target).cloned() {
                        if let Some(t_str) = tier {
                            if let Ok(t) = t_str.parse::<kervan_core::mesh::TrustTier>() {
                                peer.trust_tier = t;
                            }
                        }
                        reg.pin_peer(peer.clone())?;
                        println!("✓ Peer '{}' updated in registry.", peer.alias);
                    } else {
                        eprintln!("Approval failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
        }

        "reject" => {
            let target = args
                .get(1)
                .ok_or("Usage: kervan mesh reject <pin|urn|alias>")?;
            match call_daemon_rpc(
                "meshRejectConsent",
                serde_json::json!({ "node_id": target }),
            )
            .await
            {
                Ok(_) => {
                    println!(
                        "✓ Pending candidate peer '{}' rejected and connection dropped.",
                        target
                    );
                }
                Err(e) => {
                    let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                    if let Some(id_found) = reg.find_peer_id(target) {
                        let _ = reg.unpin_peer(&id_found);
                        println!("✓ Removed peer from registry.");
                    } else {
                        eprintln!("Rejection failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
        }

        "peers" | "list" | "approved" | "blocked" => {
            let is_approved_only = sub == "approved" || args.iter().any(|a| a == "--approved");
            let is_blocked_only = sub == "blocked" || args.iter().any(|a| a == "--blocked");
            let tier_filter = parse_tier_flag(args);

            let filter_str = if is_approved_only {
                Some("approved")
            } else if is_blocked_only {
                Some("blocked")
            } else {
                None
            };

            let peers: Vec<kervan_core::mesh::MeshPeer> = if let Ok(resp) = call_daemon_rpc(
                "meshPeers",
                serde_json::json!({
                    "filter": filter_str,
                    "tier": tier_filter,
                }),
            )
            .await
            {
                let val = if resp.is_array() {
                    resp
                } else {
                    resp.get("peers").cloned().unwrap_or(resp)
                };
                serde_json::from_value(val)?
            } else {
                let reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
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
        }

        "block" => {
            let target = args
                .get(1)
                .ok_or("Usage: kervan mesh block <alias|urn|node_id>")?;
            if let Ok(resp) =
                call_daemon_rpc("meshBlock", serde_json::json!({ "identifier": target })).await
            {
                if let Ok(peer) =
                    serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
                {
                    println!(
                        "✓ Peer '{}' ({}) has been BLOCKED.",
                        peer.alias, peer.node_urn
                    );
                    println!(
                        "  Active sessions terminated. Future handshake attempts will fail closed."
                    );
                } else {
                    println!("✓ Peer '{}' blocked.", target);
                }
            } else {
                let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                match reg.block_peer(target, None)? {
                    Some(peer) => {
                        println!(
                            "✓ Peer '{}' ({}) has been BLOCKED in registry.",
                            peer.alias, peer.node_urn
                        );
                        println!("  Future handshake attempts will fail closed.");
                    }
                    None => {
                        eprintln!("Error: Peer '{}' not found in registry.", target);
                        std::process::exit(1);
                    }
                }
            }
        }

        "unblock" => {
            let target = args.get(1).ok_or("Usage: kervan mesh unblock <alias|urn|node_id> [--tier admin|director|worker|observer]")?;
            let tier = parse_tier_flag(args);
            if let Ok(resp) = call_daemon_rpc(
                "meshUnblock",
                serde_json::json!({ "identifier": target, "tier": tier }),
            )
            .await
            {
                if let Ok(peer) =
                    serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
                {
                    println!(
                        "✓ Peer '{}' ({}) has been UNBLOCKED (Trust Tier: {:?}).",
                        peer.alias, peer.node_urn, peer.trust_tier
                    );
                } else {
                    println!("✓ Peer '{}' unblocked.", target);
                }
            } else {
                let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                let target_tier = tier
                    .as_deref()
                    .and_then(|s| s.parse::<kervan_core::mesh::TrustTier>().ok())
                    .unwrap_or(kervan_core::mesh::TrustTier::Worker);
                match reg.unblock_peer(target, target_tier)? {
                    Some(peer) => {
                        println!(
                            "✓ Peer '{}' ({}) has been UNBLOCKED in registry (Trust Tier: {:?}).",
                            peer.alias, peer.node_urn, peer.trust_tier
                        );
                    }
                    None => {
                        eprintln!("Error: Peer '{}' not found in registry.", target);
                        std::process::exit(1);
                    }
                }
            }
        }

        "set-tier" => {
            let target = args
                .get(1)
                .ok_or("Usage: kervan mesh set-tier <alias|urn|node_id> <tier>")?;
            let tier_str = args
                .get(2)
                .ok_or("Usage: kervan mesh set-tier <alias|urn|node_id> <tier>")?;
            if let Ok(resp) = call_daemon_rpc(
                "meshSetTier",
                serde_json::json!({ "identifier": target, "tier": tier_str }),
            )
            .await
            {
                if let Ok(peer) =
                    serde_json::from_value::<kervan_core::mesh::MeshPeer>(resp["peer"].clone())
                {
                    println!(
                        "✓ Peer '{}' trust tier updated to {:?}.",
                        peer.alias, peer.trust_tier
                    );
                } else {
                    println!("✓ Peer '{}' tier updated to {}.", target, tier_str);
                }
            } else {
                let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                let target_tier = tier_str
                    .parse::<kervan_core::mesh::TrustTier>()
                    .map_err(|e| format!("Invalid tier: {e}"))?;
                match reg.set_tier(target, target_tier)? {
                    Some(peer) => {
                        println!(
                            "✓ Peer '{}' trust tier updated to {:?}.",
                            peer.alias, peer.trust_tier
                        );
                    }
                    None => {
                        eprintln!("Error: Peer '{}' not found in registry.", target);
                        std::process::exit(1);
                    }
                }
            }
        }

        "remove" | "unpair" => {
            let target = args
                .get(1)
                .ok_or("Usage: kervan mesh remove <alias|urn|node_id>")?;
            if call_daemon_rpc(
                "meshRemovePeer",
                serde_json::json!({ "identifier": target }),
            )
            .await
            .is_ok()
            {
                println!("✓ Peer '{}' unpinned and removed from registry. Next encounter will trigger Consent Gate.", target);
            } else {
                let mut reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                if let Some(id_found) = reg.find_peer_id(target) {
                    let _ = reg.unpin_peer(&id_found)?;
                    println!("✓ Peer '{}' unpinned and removed from registry. Next encounter will trigger Consent Gate.", target);
                } else {
                    eprintln!("Error: Peer '{}' not found in registry.", target);
                    std::process::exit(1);
                }
            }
        }

        "pair" => {
            let target = args
                .get(1)
                .ok_or("Usage: kervan mesh pair <host:port | alias>")?;

            // If target does not contain ':' (not a host:port), check if it matches a discovered peer's alias or URN
            let endpoint = if !target.contains(':') {
                if let Ok(resp) =
                    call_daemon_rpc("meshScan", serde_json::json!({ "probe": false })).await
                {
                    let items: Vec<kervan_core::mesh::DiscoveredPeer> =
                        serde_json::from_value(resp["discovered"].clone())
                            .or_else(|_| serde_json::from_value(resp))
                            .unwrap_or_default();
                    if let Some(p) = items.iter().find(|p| {
                        p.alias.eq_ignore_ascii_case(target)
                            || p.node_urn == *target
                            || p.node_id.starts_with(target)
                    }) {
                        if let Some(ep) = p.endpoints.first() {
                            ep.clone()
                        } else {
                            target.clone()
                        }
                    } else {
                        target.clone()
                    }
                } else {
                    target.clone()
                }
            } else {
                target.clone()
            };

            println!("Initiating Noise XX handshake to {}...", endpoint);

            // Attempt to pair via running daemon RPC first
            let daemon_paired = if let Ok(resp) =
                call_daemon_rpc("meshPair", serde_json::json!({ "endpoint": endpoint })).await
            {
                let status = resp["status"].as_str().unwrap_or("");
                if status == "established" {
                    let alias = resp["peer"]["alias"].as_str().unwrap_or("unknown");
                    let urn = resp["peer"]["node_urn"].as_str().unwrap_or("unknown");
                    println!("Already paired with trusted peer '{}' ({})", alias, urn);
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
                        println!(
                            "Approve later with: kervan mesh approve <pin|urn|alias> [--tier <tier>]"
                        );
                        return Ok(());
                    }

                    println!("Pinning confirmed candidate peer as Worker into daemon registry...");
                    match call_daemon_rpc(
                        "meshApproveConsent",
                        serde_json::json!({ "node_id": node_id, "tier": "worker" }),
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
                            eprintln!("Failed to pin peer via daemon: {}", e);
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
                let id = kervan_core::mesh::NodeIdentity::load_or_create(&id_path, None)?;
                let reg = kervan_core::mesh::PeerRegistry::load_or_create(&peers_path)?;
                let reg_lock = std::sync::Arc::new(tokio::sync::RwLock::new(reg));

                match kervan_core::mesh::MeshClient::connect(&endpoint, &id, reg_lock.clone()).await
                {
                    Ok(kervan_core::mesh::HandshakeOutcome::Established(session)) => {
                        println!(
                            "Already paired with trusted peer '{}' ({})",
                            session.remote_peer.alias, session.remote_peer.node_urn
                        );
                    }
                    Ok(kervan_core::mesh::HandshakeOutcome::Quarantined {
                        candidate_peer,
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
                            println!("Candidate left at the Consent Gate (not pinned).");
                            println!(
                                "Approve later with: kervan mesh approve <pin|urn|alias> [--tier <tier>]"
                            );
                            return Ok(());
                        }
                        println!(
                            "Pinning confirmed candidate peer as Worker into {}...",
                            peers_path.display()
                        );
                        let mut r = reg_lock.write().await;
                        r.pin_peer(candidate_peer)?;
                        println!(
                            "Peer successfully pinned and verified! Zero-touch reconnection active."
                        );
                    }
                    Err(e) => {
                        eprintln!("Failed to connect and pair with {}: {}", endpoint, e);
                        std::process::exit(1);
                    }
                }
            }
        }

        "help" | "--help" | "-h" => {
            println!("Kervan Distributed Fleet Mesh Management:\n");
            println!("USAGE:");
            println!("    kervan mesh <SUBCOMMAND> [OPTIONS]\n");
            println!("SUBCOMMANDS:");
            println!(
                "    id                           Show local sovereign node identity and public key"
            );
            println!(
                "    status                       Show mesh transport listener status and peer stats"
            );
            println!("    scan [opts]                  Scan LAN for peers via mDNS/UDP (TCP probes on by default; --no-probe, --timeout <ms>)");
            println!("    pending                      List connection requests awaiting Consent Gate approval");
            println!("    approve <pin|urn|alias>      Approve pending peer into mesh (--tier admin|director|worker|observer)");
            println!(
                "    reject <pin|urn|alias>       Reject and disconnect pending candidate peer"
            );
            println!("    peers [options]              List pinned mesh peers (--approved, --blocked, --tier <tier>)");
            println!("    approved                     List approved peers only");
            println!("    blocked                      List blocked/untrusted peers only");
            println!("    block <alias|urn|id>         Revoke trust, sever active TCP session, and block peer");
            println!("    unblock <alias|urn|id>       Restore trust for peer (--tier admin|director|worker|observer)");
            println!("    set-tier <alias|urn|id> <t>  Change peer trust tier");
            println!("    remove <alias|urn|id>        Unpin peer from registry (next encounter requires Consent Gate)");
            println!("    pair <host:port|alias>       Initiate outbound Noise XX handshake with remote node (--yes skips the SAS confirmation prompt)");
            println!("    help                         Show this help menu");
        }

        other => {
            eprintln!(
                "Unknown mesh subcommand: '{}'. Run 'kervan mesh help' for available subcommands.",
                other
            );
            std::process::exit(1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{has_yes_flag, parse_tier_flag};

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn space_form_tier_flag_takes_the_next_argument() {
        assert_eq!(
            parse_tier_flag(&args(&["approve", "pin-123", "--tier", "admin"])),
            Some("admin".to_string())
        );
    }

    #[test]
    fn equals_form_tier_flag_takes_the_inline_value() {
        assert_eq!(
            parse_tier_flag(&args(&["approve", "pin-123", "--tier=director"])),
            Some("director".to_string())
        );
    }

    #[test]
    fn absent_tier_flag_yields_none() {
        assert_eq!(parse_tier_flag(&args(&["peers"])), None);
        assert_eq!(parse_tier_flag(&args(&[])), None);
    }

    #[test]
    fn trailing_tier_flag_without_a_value_yields_none() {
        assert_eq!(parse_tier_flag(&args(&["peers", "--tier"])), None);
    }

    #[test]
    fn duplicate_tier_flags_first_occurrence_wins() {
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier",
                "worker",
                "--tier=admin",
            ])),
            Some("worker".to_string())
        );
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier=observer",
                "--tier",
                "worker",
            ])),
            Some("observer".to_string())
        );
    }

    /// Issue #412: pairing confirmation is skipped only by an explicit
    /// `--yes`/`-y`/`--force` flag — never by default.
    #[test]
    fn yes_flag_is_detected_in_all_forms() {
        assert!(has_yes_flag(&args(&["pair", "h:1", "--yes"])));
        assert!(has_yes_flag(&args(&["pair", "h:1", "-y"])));
        assert!(has_yes_flag(&args(&["pair", "h:1", "--force"])));
        assert!(!has_yes_flag(&args(&["pair", "h:1"])));
        assert!(!has_yes_flag(&args(&[])));
    }
}
