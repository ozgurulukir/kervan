// Task-level pre-flight for one pending remote sub-agent execution: resolve
// the dispatcher, run the 24E E1 transport gate (session-riding + probe),
// resolve the pinned verifying key, then delegate to the Stream 0x05
// dispatch round trip.

use super::attestation::resolve_peer_verifying_key;
use super::dispatch::execute_remote_subagent;
use super::transport::{resolve_transport, TransportResolution, DISPATCH_PROBE_TIMEOUT};
use super::{emit_dispatch_failure, PeerRegistryHandle, RemoteDispatcherHandle};
use crate::engine::team::executor::TeamError;
use crate::engine::team::policy::{AgentPolicy, AgentResult};
use crate::engine::team::remote::RemoteNodeCapability;
use crate::engine::team::types::SubAgent;
use crate::mesh::MeshTransportServer;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::watch;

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
    /// Caller's worktree base ref and target branch, sent to the executing
    /// node so its worktree starts from the intended base (#1442).
    pub base_ref: Option<String>,
    pub target_branch: Option<String>,
    pub policy: Option<AgentPolicy>,
    /// Caller-declared deliverable paths (relative), published into the
    /// peer's CAS store by the worker and returned as a manifest (issue #180).
    pub deliverables: Vec<String>,
    /// Node-local catalog sink for the CAS return leg's land-time
    /// registration (ADR #180 Phase 1). `None` skips registration.
    pub catalog: Option<Arc<crate::engine::catalog::CatalogStore>>,
    /// Originating workspace trust scope (#1394), validated against the
    /// pinned peer's tier/project gates on the executing node.
    pub trust_scope: crate::engine::trust::TrustScopeStatus,
}

/// Resolves the dispatcher and pinned verifying key, then dispatches one sub-agent remotely.
pub(crate) async fn execute_remote_subagent_task(
    dispatcher_opt: Option<RemoteDispatcherHandle>,
    registry_opt: Option<PeerRegistryHandle>,
    server_opt: Option<Arc<MeshTransportServer>>,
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
        base_ref,
        target_branch,
        policy,
        deliverables,
        catalog,
        trust_scope,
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

    execute_remote_subagent(super::RemoteSubagentDispatch {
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
        base_ref: base_ref.as_deref(),
        target_branch: target_branch.as_deref(),
        policy: policy.as_ref(),
        deliverables,
        catalog,
        trust_scope,
        abort_rx,
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::team::remote_dispatch::test_cap;
    use crate::tools::builtins::remote_proxy::RemoteToolDispatcher;
    use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, MetaToolRpcResponse};
    use crate::tools::trait_def::ToolError;

    /// Dispatcher that must never be reached by the gate.
    struct NoopDispatcher;

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for NoopDispatcher {
        fn local_node_urn(&self) -> String {
            "urn:kervan:node:dispatch-origin".to_string()
        }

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
            peer: test_cap(),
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
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        };
        let (tx, rx) = tokio::sync::watch::channel(false);
        let _tx = tx;
        let result = execute_remote_subagent_task(Some(dispatcher), None, None, task, rx).await;
        let err = result.unwrap_err();
        assert_eq!(err.code, "node_unreachable", "unexpected error: {err}");
    }
}
