// Remote Sub-Agent Execution Dispatcher over Fleet Mesh Stream 0x05 (Plan 23E)
//
// Invariants:
// 1. Dispatches sub-agent tasks across Fleet Mesh using Stream 0x05 (META_TOOL_STREAM_ID)
//    through an injected `RemoteToolDispatcher`. The production dispatcher is the
//    mesh stream router (`MeshToolDispatcher`): the receiving node's router multiplexes
//    Stream 0x05 into its MeshWorker sandbox, where the registered `subagent_task`
//    tool runs the sub-agent in an ephemeral sandbox worktree.
// 2. Cryptographic Anti-Deception: verifies the Ed25519 `ToolAttestationEnvelope` against
//    the peer's pinned key AND binds `response.call_id` to `request.call_id` before any
//    inbound data is trusted.
// 3. Extraction-Guarded: scrubs outbound arguments (prompt, role, team_task) and inbound
//    results with `ExtractionGuard`.
// 4. Abort propagation: a caller-local abort drops the in-flight dispatch future AND
//    forwards a cancellation frame to the executing peer over Stream 0x07, so the
//    remote agent stops burning tokens instead of running to completion unseen.

use super::executor::TeamError;
use super::policy::{AgentPolicy, AgentResult, AgentUsage};
use super::remote::RemoteNodeCapability;
use super::types::SubAgent;
use crate::mesh::attestation::DEFAULT_MAX_CLOCK_SKEW_SECS;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::mesh::extraction::ExtractionGuard;
use crate::mesh::peers::PeerRegistry;
use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, RemoteToolDispatcher};
use crate::tools::trait_def::ExecutionLocality;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{watch, RwLock};

pub(crate) type PeerRegistryHandle = Arc<RwLock<PeerRegistry>>;
pub(crate) type RemoteDispatcherHandle = Arc<dyn RemoteToolDispatcher>;

/// Maximum allowable byte length for a remote sub-agent prompt payload (1 MiB).
/// Prevents unbounded frame expansion over Fleet Mesh Stream 0x05; dispatches exceeding
/// this threshold fail loudly pre-send rather than delivering a truncated instruction set.
pub const MAX_REMOTE_PROMPT_BYTES: usize = 1024 * 1024;

/// Probe budget for the dispatch fallback-dial gate (24E E1). A stale advertised
/// endpoint must fail in ~2s with a loud, actionable reason instead of burning the
/// full 30s handshake budget (or, worst case, silently riding the 30-minute
/// dispatch timeout) before surfacing a generic error.
pub const DISPATCH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Transport resolution verdict for one remote dispatch (24E E1).
///
/// Resolution order:
/// 1. An established Noise session exists for the target node (live entry in the
///    mesh stream router's connection table, surfaced via
///    `MeshTransportServer::list_active_peers`) => [`TransportResolution::RidingSession`].
///    Stream 0x05 dispatch frames then multiplex over that existing session exactly
///    the way mailbox (Stream 0x04) and abort (Stream 0x07) traffic already ride it —
///    `MeshStreamRouter::ensure_connection` short-circuits the dial when the
///    connection table hits.
/// 2. No live session: each advertised endpoint is TCP-probe-gated (bounded connect).
///    First endpoint that answers => [`TransportResolution::DialNeeded`] (the router
///    dials it and joins it to the same multiplexer).
/// 3. Every advertised endpoint failed the probe => [`TransportResolution::Unreachable`]
///    with a loud reason. The dispatch aborts before the expensive dial/timeout and the
///    failure is emitted on the `dispatch.remote` event feed with `ok=false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportResolution {
    /// Live Noise session for this peer: dispatch multiplexes over it (no dial).
    RidingSession,
    /// No live session; the endpoint answered the probe — dial it as fallback.
    DialNeeded(String),
    /// No live session and every advertised endpoint failed the probe.
    Unreachable { reason: String },
}

/// Builds the loud, actionable reason carried by [`TransportResolution::Unreachable`]
/// and propagated to both the `dispatch.remote` feed event (`ok=false` + `reason`)
/// and the returned [`TeamError`]. Shared so tests can pin the exact wording.
pub fn unreachable_reason(alias: &str, endpoints: &[String]) -> String {
    let endpoint_desc = if endpoints.is_empty() {
        "no advertised endpoint".to_string()
    } else {
        endpoints.join(", ")
    };
    format!(
        "node '{alias}' unreachable (probe failed on {endpoint_desc}); mesh peer may be offline \
         or behind NAT — check peer status/re-pair (outbound-first: peer dials HQ)"
    )
}

/// Resolves the transport for one dispatch to `peer` (24E E1 session-riding).
///
/// `established_node_ids` is the live established-session table (node ids with an
/// active transport session — the same source `build_node_capability_pool` uses for
/// `is_reachable`); `endpoints` are the peer's advertised dial endpoints from the
/// pinned registry. The probe reuses the bounded connect check from mesh discovery
/// (`probe_endpoint`) with a caller-supplied timeout (see [`DISPATCH_PROBE_TIMEOUT`]).
pub async fn resolve_transport(
    peer: &RemoteNodeCapability,
    established_node_ids: &HashSet<String>,
    endpoints: &[String],
    probe_timeout: Duration,
) -> TransportResolution {
    // 1. Session riding: a live connection to this node means Stream 0x05 frames
    //    multiplex over the existing Noise session — no dial, no probe needed.
    if established_node_ids.contains(&peer.node_id) {
        return TransportResolution::RidingSession;
    }
    // 2. Probe-gated fallback dial: fail fast (bounded) on stale endpoints instead of
    //    hanging the handshake budget against an offline/NATed peer.
    for endpoint in endpoints {
        if crate::mesh::discovery::probe_endpoint(endpoint, probe_timeout).await {
            return TransportResolution::DialNeeded(endpoint.clone());
        }
    }
    // 3. Loud failure with an actionable reason (zero silent timeout).
    TransportResolution::Unreachable {
        reason: unreachable_reason(&peer.alias, endpoints),
    }
}

/// Emits the failure-path `dispatch.remote` feed event (24E E1). The 24A completion
/// emit in [`execute_remote_subagent`] only fires once a response settles; dispatches
/// that never reached the peer (unreachable target, failed dial) previously vanished
/// without a trace. `ok=false` + `reason` make the miss loud on the fleet feed.
pub(crate) fn emit_dispatch_failure(peer: &RemoteNodeCapability, agent_id: &str, reason: &str) {
    emit_global(
        FeedEvent::new(EventKind::DispatchRemote)
            .node(peer.node_urn.as_str())
            .agent(peer.alias.clone())
            .extra("ok", serde_json::json!(false))
            .extra("reason", serde_json::json!(reason))
            .extra("agent_id", serde_json::json!(agent_id)),
    );
}

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Resolves the 32-byte Ed25519 verifying key for a target remote peer.
pub async fn resolve_peer_verifying_key(
    peer: &RemoteNodeCapability,
    registry: Option<&PeerRegistryHandle>,
) -> Result<VerifyingKey, TeamError> {
    // 1. Try resolving from active peer registry first
    if let Some(reg_lock) = registry {
        let reg = reg_lock.read().await;
        if let Some(p) = reg
            .find_peer(&peer.node_urn)
            .or_else(|| reg.find_peer(&peer.alias))
        {
            if let Ok(key_bytes) = BASE64.decode(&p.public_key_base64) {
                if let Ok(arr) = key_bytes.as_slice().try_into() {
                    if let Ok(vk) = VerifyingKey::from_bytes(arr) {
                        return Ok(vk);
                    }
                }
            }
        }
    }

    // 2. Fall back to hex-decoded node_id (64 hex characters = 32 bytes public key)
    if let Some(arr) = decode_hex_32(&peer.node_id) {
        if let Ok(vk) = VerifyingKey::from_bytes(&arr) {
            return Ok(vk);
        }
    }

    Err(TeamError::with_agent(
        "invalid_peer_key",
        &peer.alias,
        format!(
            "Failed to resolve pinned Ed25519 public key for remote peer '{}' ({})",
            peer.alias, peer.node_urn
        ),
    ))
}

/// Everything required to run one sub-agent on one remote peer.
pub struct RemoteSubagentDispatch<'a> {
    pub dispatcher: Arc<dyn RemoteToolDispatcher>,
    pub peer: &'a RemoteNodeCapability,
    pub verifying_key: &'a VerifyingKey,
    pub agent: &'a SubAgent,
    pub prompt: &'a str,
    pub role: Option<&'a str>,
    pub team_task: Option<&'a str>,
    pub session_id: &'a str,
    pub team_id: &'a str,
    pub model: &'a str,
    pub cwd: &'a str,
    pub project_slug: &'a str,
    pub isolate_worktrees: bool,
    pub policy: Option<&'a AgentPolicy>,
    pub abort_rx: watch::Receiver<bool>,
}

/// Dispatches a sub-agent execution remotely to a matched mesh peer,
/// validating cryptographic attestation and scrubbing secrets.
pub async fn execute_remote_subagent(
    params: RemoteSubagentDispatch<'_>,
) -> Result<AgentResult, TeamError> {
    let RemoteSubagentDispatch {
        dispatcher,
        peer,
        verifying_key,
        agent,
        prompt,
        role,
        team_task,
        session_id,
        team_id,
        model,
        cwd,
        project_slug,
        isolate_worktrees,
        policy,
        mut abort_rx,
    } = params;

    let start_time = std::time::Instant::now();
    let call_id = format!("subagent-{}-{}", agent.id, uuid::Uuid::new_v4());
    let caller_urn = "urn:baoclaw:node:local".to_string();

    let extraction_guard = ExtractionGuard::new();
    let scrubbed_prompt = extraction_guard.scrub_text(prompt);
    let scrubbed_role = role.map(|r| extraction_guard.scrub_text(r));

    if scrubbed_prompt.len() > MAX_REMOTE_PROMPT_BYTES {
        return Err(TeamError::with_agent(
            "prompt_too_large",
            &agent.id,
            format!(
                "Remote sub-agent '{}' scrubbed prompt exceeds maximum allowable size ({} bytes > {} bytes cap); refusing dispatch to prevent truncation",
                agent.id,
                scrubbed_prompt.len(),
                MAX_REMOTE_PROMPT_BYTES
            ),
        ));
    }
    let scrubbed_team_task = team_task.map(|t| extraction_guard.scrub_text(t));

    let request = MetaToolRpcRequest {
        call_id: call_id.clone(),
        tool_name: "subagent_task".to_string(),
        input: serde_json::json!({
            "agent_id": agent.id,
            "name": agent.name,
            "prompt": scrubbed_prompt,
            "team_task": scrubbed_team_task,
            "role": scrubbed_role,
            "session_id": session_id,
            "team_id": team_id,
            "model": model,
            // Informational only: the executing node never runs in this path.
            "cwd": cwd,
            "project_slug": project_slug,
            "isolate_worktrees": isolate_worktrees,
            "max_turns": policy.map(|p| p.max_turns),
            "max_cost_usd": policy.and_then(|p| p.max_cost_usd),
            "max_tokens": policy.and_then(|p| p.max_tokens),
            "timeout_secs": policy.map(|p| p.timeout_secs),
            "node_affinity": agent.node_affinity,
            "required_capabilities": agent.required_capabilities,
        }),
        caller_node_urn: caller_urn,
        locality: ExecutionLocality::Remote {
            node_urn: peer.node_urn.clone(),
            node_alias: peer.alias.clone(),
            owner_pubkey_hex: peer.node_id.clone(),
        },
        timestamp: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };

    // Dispatch over mesh with abort observation. The abort branch drops the
    // in-flight dispatch future and propagates the cancellation to the
    // executing peer over Stream 0x07 (best effort, bounded wait).
    let response = tokio::select! {
        res = dispatcher.dispatch(&peer.node_urn, request) => {
            res.map_err(|e| {
                // 24E E1: make the miss loud on the `dispatch.remote` feed (ok=false +
                // reason) before the mapped TeamError propagates. Dispatches that fail
                // mid-flight previously vanished without a fleet-visible trace.
                emit_dispatch_failure(
                    peer,
                    &agent.id,
                    &format!(
                        "Remote execution failed on peer '{}' ({}): {}",
                        peer.alias, peer.node_urn, e
                    ),
                );
                TeamError::with_agent(
                    "remote_dispatch_failed",
                    &agent.id,
                    format!("Remote execution failed on peer '{}' ({}): {}", peer.alias, peer.node_urn, e)
                )
            })?
        }
        _ = abort_rx.changed() => {
            if *abort_rx.borrow() {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    dispatcher.cancel(&peer.node_urn, &call_id),
                )
                .await
                .ok();
                return Err(TeamError::with_agent(
                    "aborted",
                    &agent.id,
                    format!("Sub-agent '{}' execution aborted while running on remote peer '{}'; cancellation forwarded", agent.id, peer.alias)
                ));
            }
            return Err(TeamError::with_agent("aborted", &agent.id, "Aborted"));
        }
    };

    // Request/response correlation: a stale or replayed response belonging to a
    // different call must never be accepted, even when correctly signed.
    if response.call_id != call_id {
        return Err(TeamError::with_agent(
            "attestation_failed",
            &agent.id,
            format!(
                "Security Alert: response call_id mismatch from node '{}' ({}): expected '{}', got '{}'",
                peer.alias, peer.node_urn, call_id, response.call_id
            ),
        ));
    }

    // Cryptographic anti-deception verification
    let payload_bytes = serde_json::to_vec(&response.result).map_err(|e| {
        TeamError::with_agent(
            "serialization_error",
            &agent.id,
            format!("Failed to serialize remote response for verification: {e}"),
        )
    })?;

    response
        .attestation
        .verify(verifying_key, &payload_bytes, Some(DEFAULT_MAX_CLOCK_SKEW_SECS))
        .map_err(|e| {
            TeamError::with_agent(
                "attestation_failed",
                &agent.id,
                format!(
                    "Security Alert: Remote tool attestation verification failed for node '{}' ({}): {}",
                    peer.alias, peer.node_urn, e
                ),
            )
        })?;

    // Inbound secret scrubbing
    let scrubbed_data = extraction_guard.scrub_value(&response.result.data);

    let output_text = if let Some(s) = scrubbed_data.as_str() {
        s.to_string()
    } else if let Some(s) = scrubbed_data.get("output").and_then(|v| v.as_str()) {
        s.to_string()
    } else {
        scrubbed_data.to_string()
    };

    let input_tokens = scrubbed_data
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output_tokens = scrubbed_data
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cost_usd = scrubbed_data
        .get("cost_usd")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let is_error = response.result.is_error;
    let duration_ms = start_time.elapsed().as_millis() as u64;

    let mut agent_res = if !is_error {
        AgentResult::success(&agent.id, output_text)
    } else {
        AgentResult::failure(&agent.id, output_text)
    };
    agent_res.usage = Some(AgentUsage {
        input_tokens,
        output_tokens,
        cache_creation_tokens: None,
        cache_read_tokens: None,
    });
    agent_res.cost_usd = cost_usd;
    agent_res.duration_ms = duration_ms;
    emit_global(
        FeedEvent::new(EventKind::DispatchRemote)
            .node(peer.node_urn.as_str())
            .extra("alias", serde_json::json!(peer.alias))
            .extra("ok", serde_json::json!(!is_error))
            .extra("cost_usd", serde_json::json!(cost_usd))
            .extra("duration_ms", serde_json::json!(duration_ms)),
    );

    // 24E E2 CAS return leg: materialize advertised CAS deliverables into the
    // caller workspace. Dormant until workers publish `deliverables` (they
    // inline text output today) — needs_cas_return is false for the current
    // response shape, so this is a zero-cost guard.
    if needs_cas_return(&scrubbed_data) {
        run_cas_return_leg(dispatcher.as_ref(), peer, &scrubbed_data, cwd).await;
    }

    Ok(agent_res)
}

/// One content-addressed deliverable advertised in a remote sub-agent's
/// response payload (24E E2 CAS return leg).
#[derive(Debug, Clone)]
struct CasDeliverable {
    path: String,
    urn: String,
    sha256: String,
}

/// Parses the `deliverables` array out of a remote response payload. Entries
/// missing any of `path` / `urn` / `sha256` (or non-object entries) are
/// skipped rather than failing the whole manifest.
///
/// Dormant-but-ready: today the mesh worker inlines its output as text, so no
/// response carries a `deliverables` manifest and [`needs_cas_return`] is
/// false everywhere. Worker-side manifest publication is a follow-up slice;
/// this leg ships ready to land bytes the moment manifests appear.
fn cas_manifest(data: &serde_json::Value) -> Vec<CasDeliverable> {
    data.get("deliverables")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| {
                    let obj = e.as_object()?;
                    Some(CasDeliverable {
                        path: obj.get("path")?.as_str()?.to_string(),
                        urn: obj.get("urn")?.as_str()?.to_string(),
                        sha256: obj.get("sha256")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// True when the remote response advertises CAS deliverables to materialize.
fn needs_cas_return(data: &serde_json::Value) -> bool {
    !cas_manifest(data).is_empty()
}

/// 24E E2 CAS return leg: materializes each advertised CAS deliverable into
/// the caller's workspace. Fetches the artifact over the dispatcher's CAS
/// back-channel, copies the verified cache file to `cwd/<path>`, then
/// re-hashes the landed bytes against the advertised `sha256` — any mismatch
/// (or traversal path) is removed / loudly skipped. The remote reference is
/// always kept on failure: a missing local copy never fails the agent run.
async fn run_cas_return_leg(
    dispatcher: &dyn RemoteToolDispatcher,
    peer: &RemoteNodeCapability,
    data: &serde_json::Value,
    cwd: &str,
) {
    for d in cas_manifest(data) {
        let fetched = dispatcher
            .fetch_artifact(&peer.node_urn, &d.urn, &d.sha256)
            .await;
        let cache_path = match fetched {
            Some(Ok(p)) => p,
            _ => {
                eprintln!(
                    "[cas-return] deliverable fetch failed: {} ({}) — keeping remote reference",
                    d.path,
                    fetched
                        .as_ref()
                        .and_then(|r| r.as_ref().err())
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "dispatcher lacks CAS fetch".into())
                );
                continue;
            }
        };
        if d.path.contains("..") {
            eprintln!(
                "[cas-return] rejected traversal path '{}' from peer '{}' — skipped",
                d.path, peer.alias
            );
            continue;
        }
        let dest = std::path::Path::new(cwd).join(&d.path);
        if let Some(parent) = dest.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                eprintln!(
                    "[cas-return] mkdir {} failed: {e} — keeping remote reference",
                    parent.display()
                );
                continue;
            }
        }
        match tokio::fs::copy(&cache_path, &dest).await {
            Err(e) => {
                eprintln!(
                    "[cas-return] copy to {} failed: {e} — keeping remote reference",
                    dest.display()
                );
            }
            Ok(_) => {
                // Re-hash the landed bytes: the cache was verified at fetch
                // time, but the local copy must stand on its own before the
                // agent's downstream consumers trust it.
                let landed = tokio::fs::read(&dest).await.unwrap_or_default();
                use sha2::Digest as _;
                let mut hasher = sha2::Sha256::new();
                hasher.update(&landed);
                let got = format!("{:x}", hasher.finalize());
                if got != d.sha256 {
                    let _ = tokio::fs::remove_file(&dest).await;
                    eprintln!(
                        "[cas-return] sha mismatch for {} (expected {}, got {}) — landed file removed",
                        d.path, d.sha256, got
                    );
                } else {
                    eprintln!("[cas-return] fetched {} sha ok from {}", d.path, peer.alias);
                }
            }
        }
    }
}

/// One pending remote sub-agent execution, resolved by pre-flight locality evaluation.
pub(crate) struct RemoteSubagentTask {
    pub peer: RemoteNodeCapability,
    pub agent: SubAgent,
    pub prompt: String,
    pub role: Option<String>,
    pub team_task: Option<String>,
    pub session_id: String,
    pub team_id: String,
    pub model: String,
    pub cwd: String,
    pub project_slug: String,
    pub isolate_worktrees: bool,
    pub policy: Option<AgentPolicy>,
}

/// Resolves the dispatcher and pinned verifying key, then dispatches one sub-agent remotely.
pub(crate) async fn execute_remote_subagent_task(
    dispatcher_opt: Option<RemoteDispatcherHandle>,
    registry_opt: Option<PeerRegistryHandle>,
    server_opt: Option<std::sync::Arc<crate::mesh::MeshTransportServer>>,
    task: RemoteSubagentTask,
    abort_rx: watch::Receiver<bool>,
) -> Result<AgentResult, TeamError> {
    let RemoteSubagentTask {
        peer,
        agent,
        prompt,
        role,
        team_task,
        session_id,
        team_id,
        model,
        cwd,
        project_slug,
        isolate_worktrees,
        policy,
    } = task;

    let dispatcher = dispatcher_opt.ok_or_else(|| {
        TeamError::with_agent(
            "remote_dispatcher_missing",
            &agent.id,
            format!(
                "Sub-agent '{}' targets remote node '{}' ({}), but this node has no RemoteToolDispatcher \
                 (Fleet Mesh transport is disabled or the stream router was not configured). \
                 Set 'fallback_local: true' on this agent to run it locally, or remove its \
                 node_affinity/required_capabilities.",
                agent.id, peer.alias, peer.node_urn
            ),
        )
    })?;

    // 24E E1: resolve the transport verdict BEFORE any dial or handshake work.
    // Riding detection uses the live mesh stream-router connection table; the
    // fallback probe reuses mesh discovery's bounded connect check. An
    // unreachable peer aborts loudly here instead of burning the 30s handshake
    // budget (or silently riding the 30-minute dispatch timeout).
    let established: HashSet<String> = match server_opt {
        Some(server) => server.list_active_peers().await.into_iter().collect(),
        None => HashSet::new(),
    };
    let endpoints: Vec<String> = match registry_opt.as_ref() {
        Some(reg_lock) => {
            let reg = reg_lock.read().await;
            reg.find_peer(&peer.node_urn)
                .or_else(|| reg.find_peer(&peer.alias))
                .map(|p| p.endpoints.clone())
                .unwrap_or_default()
        }
        None => Vec::new(),
    };
    match resolve_transport(&peer, &established, &endpoints, DISPATCH_PROBE_TIMEOUT).await {
        TransportResolution::RidingSession | TransportResolution::DialNeeded(_) => {}
        TransportResolution::Unreachable { reason } => {
            emit_dispatch_failure(&peer, &agent.id, &reason);
            return Err(TeamError::with_agent("node_unreachable", &agent.id, reason));
        }
    }

    let verifying_key = resolve_peer_verifying_key(&peer, registry_opt.as_ref()).await?;

    execute_remote_subagent(RemoteSubagentDispatch {
        dispatcher,
        peer: &peer,
        verifying_key: &verifying_key,
        agent: &agent,
        prompt: &prompt,
        role: role.as_deref(),
        team_task: team_task.as_deref(),
        session_id: &session_id,
        team_id: &team_id,
        model: &model,
        cwd: &cwd,
        project_slug: &project_slug,
        isolate_worktrees,
        policy: policy.as_ref(),
        abort_rx,
    })
    .await
}

/// Records execution-locality provenance on an agent before dispatch. Attestation starts
/// as "pending" and is only finalized by [`mark_attestation_outcome`] once the remote
/// call actually settles.
pub(crate) fn annotate_locality(agent: &mut SubAgent, target: Option<&RemoteNodeCapability>) {
    match target {
        Some(peer) => {
            let m = &mut agent.metadata;
            m.insert("execution_locality".to_string(), "remote".to_string());
            m.insert("executing_node_urn".to_string(), peer.node_urn.clone());
            m.insert("executing_node_alias".to_string(), peer.alias.clone());
            m.insert("attestation_status".to_string(), "pending".to_string());
        }
        None => {
            agent
                .metadata
                .insert("execution_locality".to_string(), "local".to_string());
            if agent.node_affinity.is_some() || !agent.required_capabilities.is_empty() {
                agent
                    .metadata
                    .insert("affinity_fallback_local".to_string(), "true".to_string());
            }
        }
    }
}

/// Finalizes attestation provenance once a remote call settles: "verified" only after an
/// attested response was accepted, "unverified" when the dispatch failed at any stage.
pub(crate) fn mark_attestation_outcome(agent: &mut SubAgent, verified: bool) {
    let is_remote = agent
        .metadata
        .get("execution_locality")
        .map(|v| v == "remote")
        .unwrap_or(false);
    if is_remote {
        let status = if verified { "verified" } else { "unverified" };
        agent
            .metadata
            .insert("attestation_status".to_string(), status.to_string());
    }
}

impl super::executor::TeamExecutor {
    /// Clones the dispatcher and peer-registry handles used for remote dispatch, falling
    /// back to the shared engine kit when no executor-level override was set.
    pub(crate) fn remote_dispatch_handles(
        &self,
    ) -> (Option<RemoteDispatcherHandle>, Option<PeerRegistryHandle>) {
        // Late-bind reads: the kit's mesh cell may be populated any time
        // after this executor (and the TeamTool kit it cloned from) were
        // constructed — read at call time, never frozen at construction.
        let kit_peers = self.kit.mesh.peers();
        (
            self.remote_dispatcher
                .clone()
                .or_else(|| self.kit.mesh.remote_dispatcher()),
            self.mesh_peers.clone().or(kit_peers),
        )
    }

    /// Builds the active node capability pool from injected pool, peer registry, mesh transport server, and discovery.
    pub async fn build_node_capability_pool(
        &self,
    ) -> Vec<crate::engine::team::remote::RemoteNodeCapability> {
        if let Some(ref pool) = self.node_capability_pool {
            return pool.clone();
        }

        let mut pinned_peers = Vec::new();
        // Late-bind reads (kit cell may be filled any time after construction).
        let kit_peers = self.kit.mesh.peers();
        let registry_handle = self.mesh_peers.as_ref().or(kit_peers.as_ref());
        if let Some(reg_lock) = registry_handle {
            let reg = reg_lock.read().await;
            pinned_peers = reg.list_peers();
        } else if let Some(ref server) = self.kit.mesh.server() {
            let reg = server.state.registry.read().await;
            pinned_peers = reg.list_peers();
        } else {
            // No live registry handle: fall back to the on-disk pinned registry. The
            // read must stay off the async path, and without a transport server every
            // peer resolves as unreachable below (fail-closed).
            let default_path = crate::engine::session_persistence::default_baoclaw_home_dir()
                .join("mesh_peers.json");
            if default_path.exists() {
                if let Ok(Ok(reg)) =
                    tokio::task::spawn_blocking(move || PeerRegistry::load_or_create(&default_path))
                        .await
                {
                    pinned_peers = reg.list_peers();
                }
            }
        }

        // Only peers with a live transport session are considered reachable. Without a
        // mesh server this set is empty: endpoints recorded on disk prove pairing, not
        // reachability, and stale entries would surface as confusing dispatch errors.
        let active_peer_ids: HashSet<String> = if let Some(ref server) = self.kit.mesh.server() {
            server.list_active_peers().await.into_iter().collect()
        } else {
            HashSet::new()
        };

        let mut discovered_caps: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(ref disc) = self.kit.mesh.discovery() {
            for d in disc.list_discovered().await {
                discovered_caps.insert(d.node_id, d.capabilities);
            }
        }

        // Reachability verdict: the heartbeat-fallback path is unreachable. `is_reachable`
        // is derived exclusively from live transport sessions (`active_peer_ids`);
        // `MeshPeer::last_seen_at` heartbeat freshness is never consulted, so a peer
        // recorded seconds ago still resolves as unreachable without a mesh server.
        // This is intentional fail-closed behavior: on-disk heartbeats prove pairing,
        // not reachability, and granting reachability from stale timestamps would
        // surface confusing dispatch errors instead of a clean locality verdict.
        let mut pool = Vec::with_capacity(pinned_peers.len());
        for peer in pinned_peers {
            let is_reachable = active_peer_ids.contains(&peer.node_id);
            let caps = discovered_caps.remove(&peer.node_id).unwrap_or_default();
            pool.push(
                crate::engine::team::remote::RemoteNodeCapability::new(
                    peer.node_id,
                    peer.node_urn,
                    peer.alias,
                    caps,
                )
                .with_reachable(is_reachable)
                .with_trust_tier(peer.trust_tier),
            );
        }

        pool
    }

    /// Evaluates execution locality for a sub-agent against the node capability pool.
    ///
    /// Returns:
    /// - `Ok(Some(peer))` if the agent matches a remote peer for cross-host execution
    /// - `Ok(None)` if the agent executes locally (no affinity or explicit fallback_local triggered)
    /// - `Err(TeamError)` if matching fails loudly with zero silent fallback
    pub fn evaluate_agent_locality(
        &self,
        agent: &SubAgent,
        pool: &[crate::engine::team::remote::RemoteNodeCapability],
    ) -> Result<Option<crate::engine::team::remote::RemoteNodeCapability>, TeamError> {
        match crate::engine::team::remote::RemoteNodeSelector::select_node_for_agent(agent, pool) {
            Ok(Some(peer)) => Ok(Some(peer.clone())),
            Ok(None) => Ok(None),
            Err(e) => {
                if agent.fallback_local {
                    Ok(None)
                } else {
                    let pool_summary: Vec<String> = pool
                        .iter()
                        .map(|p| {
                            let tier_str = p
                                .trust_tier
                                .map(|t| t.to_string())
                                .unwrap_or_else(|| "unknown".to_string());
                            format!(
                                "{} (urn={}, reachable={}, tier={})",
                                p.alias, p.node_urn, p.is_reachable, tier_str
                            )
                        })
                        .collect();
                    let pool_desc = if pool_summary.is_empty() {
                        "empty (no connected mesh peers)".to_string()
                    } else {
                        pool_summary.join("; ")
                    };
                    let err_msg = match e {
                        crate::engine::team::remote::RemoteDispatchError::AffinityNotFound(
                            ref aff,
                        ) => {
                            format!(
                                "Node affinity '{}' could not be resolved among connected mesh peers. Available peer pool: [{}]. To allow local execution when peer is unavailable, set 'fallback_local: true'.",
                                aff, pool_desc
                            )
                        }
                        crate::engine::team::remote::RemoteDispatchError::NoMatchingPeer(
                            ref caps,
                        ) => {
                            format!(
                                "No mesh peer found matching required capabilities: {:?}. Available peer pool: [{}]. To allow local execution when no peer matches, set 'fallback_local: true'.",
                                caps, pool_desc
                            )
                        }
                        crate::engine::team::remote::RemoteDispatchError::ExecutionFailed {
                            ref node_urn,
                            ref reason,
                        } => {
                            format!(
                                "Remote node '{}' is ineligible for execution: {}. Available peer pool: [{}].",
                                node_urn, reason, pool_desc
                            )
                        }
                    };
                    Err(TeamError::with_agent(
                        "remote_dispatch_failed",
                        &agent.id,
                        err_msg,
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::builtins::remote_proxy::MetaToolRpcResponse;
    use crate::tools::trait_def::ToolError;
    use std::collections::HashSet;
    use std::time::Duration;

    fn cap() -> RemoteNodeCapability {
        RemoteNodeCapability::new("nodeid123", "urn:baoclaw:node:nodeid123", "laptop", vec![])
    }

    /// 24E E1: a live established session for this node id resolves to RidingSession —
    /// the stale advertised endpoint must NOT be probed (no wasted connect budget).
    #[tokio::test]
    async fn t_riding_hit() {
        let established: HashSet<String> = HashSet::from(["nodeid123".to_string()]);
        let endpoints = vec!["127.0.0.1:1".to_string()];
        let resolution =
            resolve_transport(&cap(), &established, &endpoints, DISPATCH_PROBE_TIMEOUT).await;
        assert!(
            matches!(resolution, TransportResolution::RidingSession),
            "dead endpoint must not be probed when a session is established"
        );
    }

    /// 24E E1: stale endpoint fails the bounded probe => Unreachable with a loud reason
    /// naming the alias, the endpoint, and the outbound-first remedy.
    #[tokio::test]
    async fn t_probe_fail_unreachable() {
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec!["10.255.255.1:1".to_string()];
        let resolution =
            resolve_transport(&cap(), &established, &endpoints, DISPATCH_PROBE_TIMEOUT).await;
        match resolution {
            TransportResolution::Unreachable { reason } => {
                assert!(
                    reason.contains("laptop"),
                    "reason must name alias: {reason}"
                );
                assert!(
                    reason.contains("10.255.255.1:1"),
                    "reason must name endpoint: {reason}"
                );
                assert!(
                    reason.contains("outbound-first"),
                    "reason must carry remedy: {reason}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    /// 24E E1: no advertised endpoints => Unreachable with the explicit wording.
    #[tokio::test]
    async fn t_no_endpoints() {
        let established: HashSet<String> = HashSet::new();
        let endpoints: Vec<String> = vec![];
        let resolution =
            resolve_transport(&cap(), &established, &endpoints, DISPATCH_PROBE_TIMEOUT).await;
        match resolution {
            TransportResolution::Unreachable { reason } => {
                assert!(
                    reason.contains("no advertised endpoint"),
                    "reason: {reason}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    /// 24E E1: an endpoint that answers the bounded probe => DialNeeded(endpoint).
    #[tokio::test]
    async fn t_probe_ok_dial() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr").to_string();
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec![addr.clone()];
        let resolution =
            resolve_transport(&cap(), &established, &endpoints, DISPATCH_PROBE_TIMEOUT).await;
        assert_eq!(resolution, TransportResolution::DialNeeded(addr));
    }

    /// 24E E1: the dispatch probe budget is a bounded 2s connect window.
    #[test]
    fn t_probe_timeout_const() {
        assert_eq!(DISPATCH_PROBE_TIMEOUT, Duration::from_secs(2));
    }

    /// 24E E1: a connect exceeding its timeout reports false (paused clock —
    /// deterministic, no wall-clock wait).
    #[tokio::test(start_paused = true)]
    async fn t_probe_false_paused() {
        assert!(
            !crate::mesh::discovery::probe_endpoint("10.255.255.1:1", Duration::from_millis(100))
                .await
        );
    }

    /// Dispatcher that must never be reached by the gate.
    struct NoopDispatcher;

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for NoopDispatcher {
        async fn dispatch(
            &self,
            _target_node_urn: &str,
            _request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            Err(ToolError::ExecutionFailed("never reached".into()))
        }

        async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}
    }

    /// 24E E1 gate: an unreachable node aborts dispatch BEFORE any RPC — the dispatcher
    /// is never reached and the loud `node_unreachable` error is returned.
    #[tokio::test]
    async fn t_gate_node_unreachable() {
        let dispatcher: RemoteDispatcherHandle = Arc::new(NoopDispatcher);
        let task = RemoteSubagentTask {
            peer: cap(),
            agent: SubAgent::new("a1", "p"),
            prompt: "p".into(),
            role: None,
            team_task: None,
            session_id: "s".into(),
            team_id: "t".into(),
            model: "m".into(),
            cwd: ".".into(),
            project_slug: "proj".into(),
            isolate_worktrees: false,
            policy: None,
        };
        let (tx, rx) = tokio::sync::watch::channel(false);
        let _tx = tx;
        let result = execute_remote_subagent_task(Some(dispatcher), None, None, task, rx).await;
        let err = result.unwrap_err();
        assert_eq!(err.code, "node_unreachable", "unexpected error: {err}");
    }

    // ---- 24E E2: CAS return leg ----

    /// Dispatcher whose meta-tool RPCs are never reached; only the CAS
    /// artifact back-channel is live, resolving to a caller-provided cache path.
    struct FakeCasDispatcher(std::path::PathBuf);

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for FakeCasDispatcher {
        async fn dispatch(
            &self,
            _target_node_urn: &str,
            _request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            Err(ToolError::ExecutionFailed("unused".into()))
        }

        async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}

        async fn fetch_artifact(
            &self,
            _peer_urn: &str,
            _urn: &str,
            _sha256: &str,
        ) -> Option<std::io::Result<std::path::PathBuf>> {
            Some(Ok(self.0.clone()))
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    /// 24E E2: manifest parsing keeps exactly the well-formed deliverable entries —
    /// non-objects, non-string fields, and entries missing urn/sha are skipped.
    #[test]
    fn t_cas_manifest_valid_and_malformed() {
        let data: serde_json::Value = serde_json::json!({
            "output": "text",
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:baoclaw:cas:a1", "sha256": sha256_hex(b"ok") },
                "not-an-object",
                { "path": 42, "urn": "urn:baoclaw:cas:b2", "sha256": "x" },
                { "path": "no-urn.md" }
            ]
        });
        let manifest = cas_manifest(&data);
        assert_eq!(
            manifest.len(),
            1,
            "only the valid entry survives: {manifest:?}"
        );
        assert_eq!(manifest[0].path, "sub/out.md");
        assert_eq!(manifest[0].urn, "urn:baoclaw:cas:a1");
        assert_eq!(manifest[0].sha256, sha256_hex(b"ok"));
        assert!(needs_cas_return(&data));
    }

    /// 24E E2: the current worker response shape (inline text, no manifest)
    /// must not trigger the CAS return leg.
    #[test]
    fn t_needs_cas_return_false_for_worker_shape() {
        let data: serde_json::Value = serde_json::json!({ "agent_id": "a1", "output": "done" });
        assert!(!needs_cas_return(&data));
    }

    /// 24E E2: a cache file whose bytes do not match the advertised sha256 must
    /// never land in the caller's workspace — the landed copy is removed.
    #[tokio::test]
    async fn t_cas_return_corrupt_sha_removed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, "WRONG BYTES").unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "landed.txt", "urn": "urn:baoclaw:cas:a1",
                  "sha256": sha256_hex(b"the genuine artifact") }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &cap(),
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !cwd.join("landed.txt").exists(),
            "corrupt-sha artifact must not survive in the workspace"
        );
    }

    /// 24E E2: a traversal path from a (possibly hostile) peer is rejected
    /// before any file is written outside the caller's workspace.
    #[tokio::test]
    async fn t_cas_return_rejects_path_traversal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "../evil", "urn": "urn:baoclaw:cas:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &cap(),
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        assert!(
            !tmp.path().join("evil").exists() && !cwd.join("evil").exists(),
            "traversal path must not write outside the workspace"
        );
    }

    /// 24E E2: the happy path — a sha-verified cache file lands at
    /// `cwd/<path>` with byte-identical content.
    #[tokio::test]
    async fn t_cas_return_happy_path_lands_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"genuine artifact bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:baoclaw:cas:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &cap(),
            &data,
            cwd.to_str().unwrap(),
        )
        .await;
        let landed = tokio::fs::read(cwd.join("sub/out.md")).await.unwrap();
        assert_eq!(landed, content, "landed bytes must match the artifact");
    }
}
