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
//
// Submodule layout:
// - `transport`   — 24E E1 session-riding resolution + probe-gated fallback dial
// - `attestation` — pinned Ed25519 verifying-key resolution for a target peer
// - `task`        — task-level pre-flight (dispatcher/gate/key) then delegation
// - `dispatch`    — the Stream 0x05 round trip: request build, attested response
// - `cas_return`  — 24E E2 materialization of advertised CAS deliverables

use super::executor::TeamError;
use crate::engine::team::remote::RemoteNodeCapability;
use crate::engine::team::types::SubAgent;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::mesh::peers::PeerRegistry;
use crate::tools::builtins::remote_proxy::RemoteToolDispatcher;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

mod attestation;
mod cas_return;
#[cfg(test)]
mod cas_return_tests;
mod dispatch;
mod task;
mod transport;

pub use attestation::resolve_peer_verifying_key;
pub use dispatch::{execute_remote_subagent, RemoteSubagentDispatch};
pub(crate) use task::{execute_remote_subagent_task, RemoteSubagentTask};
pub use transport::{
    resolve_transport, unreachable_reason, TransportResolution, DISPATCH_PROBE_TIMEOUT,
};

pub(crate) type PeerRegistryHandle = Arc<RwLock<PeerRegistry>>;
pub(crate) type RemoteDispatcherHandle = Arc<dyn RemoteToolDispatcher>;

/// Maximum allowable byte length for a remote sub-agent prompt payload (1 MiB).
/// Prevents unbounded frame expansion over Fleet Mesh Stream 0x05; dispatches exceeding
/// this threshold fail loudly pre-send rather than delivering a truncated instruction set.
pub const MAX_REMOTE_PROMPT_BYTES: usize = 1024 * 1024;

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
    /// Clones the dispatcher, peer-registry, and transport-server handles used for
    /// remote dispatch, falling back to the shared engine kit when no executor-level
    /// override was set. The transport server feeds the 24E E1 session-riding gate.
    pub(crate) fn remote_dispatch_handles(
        &self,
    ) -> (
        Option<RemoteDispatcherHandle>,
        Option<PeerRegistryHandle>,
        Option<Arc<crate::mesh::MeshTransportServer>>,
    ) {
        // Late-bind reads: the kit's mesh cell may be populated any time
        // after this executor (and the TeamTool kit it cloned from) were
        // constructed — read at call time, never frozen at construction.
        // One atomic snapshot (#1077): all three handles derive from the
        // same stack generation, never a half-bound mix.
        let snap = self.kit.mesh.snapshot();
        (
            self.remote_dispatcher
                .clone()
                .or_else(|| snap.remote_dispatcher()),
            self.mesh_peers.clone().or_else(|| snap.peers()),
            snap.server(),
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
        // Late-bind reads (kit cell may be filled any time after
        // construction) via one atomic snapshot (#1077). Under the
        // stack-cell shape, `peers()` derives from the server's own
        // registry, so a missing peers handle implies no server — the
        // former server-registry branch is subsumed by derivation.
        let snap = self.kit.mesh.snapshot();
        let snap_peers = snap.peers();
        let registry_handle = self.mesh_peers.as_ref().or(snap_peers.as_ref());
        if let Some(reg_lock) = registry_handle {
            let reg = reg_lock.read().await;
            pinned_peers = reg.list_peers();
        } else {
            // No live registry handle: fall back to the on-disk pinned registry. The
            // read must stay off the async path, and without a transport server every
            // peer resolves as unreachable below (fail-closed).
            let default_path = crate::brand::state_path("mesh_peers.json");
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
        let active_peer_ids: HashSet<String> = if let Some(server) = snap.server() {
            server.list_active_peers().await.into_iter().collect()
        } else {
            HashSet::new()
        };

        let mut discovered_caps: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(disc) = snap.discovery() {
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
                .with_trust_tier(peer.trust_tier)
                .with_allowed_projects(peer.allowed_projects.clone()),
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

/// Shared across the submodule test mods (transport, task, cas_return).
/// Carries a realistic pinned-peer allowlist so cas_return's tenant gate
/// passes for the `proj-x` URNs the fixtures use.
#[cfg(test)]
pub(crate) fn test_cap() -> RemoteNodeCapability {
    RemoteNodeCapability::new("nodeid123", "urn:kervan:node:nodeid123", "laptop", vec![])
        .with_allowed_projects(vec!["proj-x".to_string()])
}
