//! Per-agent dispatch seam (#958): the triplicated middle of the
//! parallel / sequence / DAG mode loops — capture+start (sequence),
//! locality, annotate, worktree-create, `SpawnDispatch` assembly,
//! the remote/local spawn branch, and the absorb tail — lives here
//! once.
//!
//! The frozen per-mode strategy table (plan §2) is passed in as data:
//! prompt enrichment, capture timing/cwd, start flag, remote-cwd
//! split, failure mapping (fail-fast vs continue), catalog choice,
//! and absorb routing/order. The mode loops keep every close/return,
//! scheduler, wave/checkpoint and final-sweep decision — this seam
//! returns data, it does not unify semantics away.

use super::{SubAgent, TeamBudgetGuard, TeamExecutor, TeamModePreamble, SUBAGENT_EXCLUDED_TOOLS};
use crate::api::unified::UnifiedClient;
use crate::engine::team::deliverables;
use crate::engine::team::remote::RemoteNodeCapability;
use crate::engine::team::remote_dispatch::annotate_locality;
use crate::tools::trait_def::Tool;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{broadcast, watch};

// ── Verbatim move of the former `executor.rs` `SpawnDispatch` ────────────

/// Everything [`TeamExecutor::dispatch_spawned_agent`] needs to run
/// one agent remotely or locally (#958). `cwd` is the local execution
/// directory; `remote_cwd` is the precomputed display string sent to
/// the peer (sequence mode reports the team cwd remotely — preserved
/// deliberately, see the helper).
pub(super) struct SpawnDispatch {
    pub(super) remote_target: Option<RemoteNodeCapability>,
    pub(super) remote_dispatcher:
        Option<crate::engine::team::remote_dispatch::RemoteDispatcherHandle>,
    pub(super) mesh_peers: Option<crate::engine::team::remote_dispatch::PeerRegistryHandle>,
    pub(super) mesh_server: Option<Arc<crate::mesh::MeshTransportServer>>,
    pub(super) agent: Option<SubAgent>,
    pub(super) agent_id: String,
    pub(super) prompt: String,
    pub(super) role: Option<String>,
    pub(super) team_task: Option<String>,
    pub(super) session_id: String,
    pub(super) team_id: String,
    pub(super) model: String,
    pub(super) cwd: PathBuf,
    pub(super) remote_cwd: String,
    pub(super) project_slug: String,
    pub(super) isolate_worktrees: bool,
    /// Caller's explicit worktree base ref (may be `None` ⇒ peer HEAD).
    pub(super) base_ref: Option<String>,
    /// Caller's target branch for the eventual harvest merge.
    pub(super) target_branch: Option<String>,
    pub(super) policy: crate::engine::team::policy::AgentPolicy,
    pub(super) deliverables: Vec<String>,
    pub(super) catalog: Option<Arc<crate::engine::catalog::CatalogStore>>,
    pub(super) api_client: Arc<UnifiedClient>,
    pub(super) tools: Vec<Arc<dyn Tool>>,
    pub(super) abort_rx: watch::Receiver<bool>,
    pub(super) kit: crate::engine::kit::HeadlessEngineKit,
    pub(super) event_tx: Option<broadcast::Sender<crate::engine::team::events::TeamEvent>>,
    pub(super) budget: TeamBudgetGuard,
    /// Originating workspace trust scope (#1394), stamped on the wire for
    /// remote sub-agents so the executing node enforces the same scope.
    pub(super) trust_scope: crate::engine::trust::TrustScopeStatus,
}

// ── dispatch_agent (pre-flight + assembly) ───────────────────────────────

/// What a mode loop hands the seam. `prompt` is already enriched by
/// the mode (chain/deps/none — frozen table), so the seam never sees
/// previous_result or the scheduler.
pub(super) struct DispatchRequest<'a> {
    pub(super) agent_id: &'a str,
    pub(super) prompt: String,
    /// `Some(target)` ⇒ locality pre-resolved by the caller (parallel
    /// bulk pre-flight); `None` ⇒ the seam evaluates now against
    /// `node_pool` via `evaluate_agent_locality` (enriched errors +
    /// `fallback_local` handling preserved).
    pub(super) remote_target: Option<Option<RemoteNodeCapability>>,
    /// Caller-built capability pool (never built inside — the DAG
    /// pool-before-preamble await ordering is pinned).
    pub(super) node_pool: &'a [RemoteNodeCapability],
    /// Catalog for the spawn. Sequence froze `self.kit.catalog`
    /// (unscoped kit); parallel/DAG pass `None` and get the
    /// trust-scoped kit's catalog. Carried explicitly, not normalized.
    pub(super) catalog: Option<Arc<crate::engine::catalog::CatalogStore>>,
    pub(super) team_task: Option<String>,
    /// `true` ⇒ capture deliverable base version at the team cwd +
    /// `agent.start()`, BEFORE locality (sequence only). DAG passes
    /// `false`: its capture+start runs at the call site after the
    /// `start_node` gate, at the agent cwd (frozen). Parallel never
    /// does either in-loop (bulk capture before the loop).
    pub(super) capture_and_start: bool,
    /// `true` ⇒ `remote_cwd` is the team cwd even though the local run
    /// is in the per-agent (worktree) cwd — sequence's frozen split.
    /// Parallel/DAG pass `false` (remote cwd == agent cwd).
    pub(super) remote_cwd_is_team_cwd: bool,
    /// DAG only: `true` ⇒ on worktree-create success also stamp the
    /// scheduler node's `worktree_path`/`worktree_branch` (dual-stamp).
    pub(super) stamp_dag_node: bool,
    /// DAG only: the pre-locality agent clone used for the remote
    /// snapshot + deliverables (frozen stale-clone wart). Parallel/
    /// sequence pass `None` — the seam clones the live agent at
    /// assembly (parallel's `expect("agent exists")` lives at its
    /// call site, sequence's `Some(agent.clone())` is the live clone).
    pub(super) agent_snapshot: Option<SubAgent>,
}

/// Seam failure. `msg` already carries the mode's frozen wording
/// (`"Failed to create worktree for agent {id}: {e}"` / the enriched
/// locality message); the caller maps it through the frozen table
/// (close+return vs scheduler fail/continue + `skip_dependents`).
pub(super) enum DispatchFailure {
    Locality { msg: String },
    Worktree { msg: String },
}

impl TeamExecutor {
    /// Per-agent pre-flight + `SpawnDispatch` assembly (#958).
    ///
    /// Order is frozen: [sequence-only capture+start at team cwd] →
    /// locality (unless pre-resolved) → `annotate_locality` →
    /// worktree create + stamp (DAG node dual-stamp via
    /// `stamp_dag_node`) → assembly. Role/session/policy derive from
    /// the live agent at assembly — the modes' bulk snapshots read
    /// the same immutable inputs (annotate touches only locality
    /// metadata), so values are unchanged.
    ///
    /// `agent` is `None` only on the DAG missing-agent path (frozen
    /// silent-local: worktree still created/stamped on the node,
    /// spawn carries no agent snapshot). This seam never touches
    /// scheduler decisions or closes the team.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn dispatch_agent(
        &self,
        pre: &TeamModePreamble,
        mut agent: Option<&mut SubAgent>,
        req: DispatchRequest<'_>,
        project_slug: String,
        abort_rx: watch::Receiver<bool>,
        budget: &TeamBudgetGuard,
        mut dag_stamp: Option<&mut crate::engine::team::scheduler::DagScheduler>,
    ) -> Result<SpawnDispatch, DispatchFailure> {
        let agent_id = req.agent_id;

        if req.capture_and_start {
            if let Some(agent) = agent.as_deref_mut() {
                deliverables::capture_deliverable_base_version(
                    &pre.cwd,
                    agent,
                    &pre.team_id,
                    &self.kit.catalog,
                )
                .await;
                agent.start();
            }
        }

        let remote_target = match req.remote_target {
            Some(target) => target,
            None => match agent.as_deref() {
                Some(a) => match self.evaluate_agent_locality(a, req.node_pool) {
                    Ok(target) => target,
                    Err(e) => {
                        return Err(DispatchFailure::Locality {
                            msg: e.message.clone(),
                        });
                    }
                },
                // DAG missing-agent ⇒ silent local (frozen).
                None => None,
            },
        };
        let is_remote = remote_target.is_some();

        if let Some(agent_mut) = agent.as_deref_mut() {
            annotate_locality(agent_mut, remote_target.as_ref());
        }

        let agent_cwd = if pre.is_isolated && !is_remote {
            match crate::engine::team::worktree::WorktreeManager::create_worktree(
                &pre.cwd,
                &pre.team_id,
                agent_id,
                pre.base_ref.as_deref(),
            )
            .await
            {
                Ok(wt) => {
                    if let Some(agent_mut) = agent.as_deref_mut() {
                        agent_mut.worktree_path = Some(wt.path.to_string_lossy().to_string());
                        agent_mut.worktree_branch = Some(wt.branch_name.clone());
                    }
                    if req.stamp_dag_node {
                        if let Some(node) =
                            dag_stamp.as_mut().and_then(|s| s.get_node_mut(agent_id))
                        {
                            node.worktree_path = Some(wt.path.to_string_lossy().to_string());
                            node.worktree_branch = Some(wt.branch_name.clone());
                        }
                    }
                    wt.path
                }
                Err(e) => {
                    return Err(DispatchFailure::Worktree {
                        msg: format!("Failed to create worktree for agent {agent_id}: {e}"),
                    });
                }
            }
        } else {
            pre.cwd.clone()
        };

        let remote_cwd = if req.remote_cwd_is_team_cwd {
            pre.cwd.to_string_lossy().to_string()
        } else {
            agent_cwd.to_string_lossy().to_string()
        };

        let deliverables = match (&req.agent_snapshot, &agent) {
            (Some(snap), _) => snap.deliverables.clone(),
            (None, Some(a)) => a.deliverables.clone(),
            (None, None) => Vec::new(),
        };
        let (remote_dispatcher, mesh_peers, mesh_server) = self.remote_dispatch_handles();
        let mut kit = self.kit_with_trust_scope();
        // #1332: when `teams.auto_grant_worktree_root` is on (stamped on the
        // kit's headless bridge at startup), this agent's bridge is scoped to
        // its own worktree root (fresh grant cells, runtime-only). `read_only`
        // carries a bridge but `auto_grant_worktree_root` stays false there,
        // so nothing is created. A remote agent's worktree is
        // on the peer host (`agent_cwd == pre.cwd`), so it gets no local
        // scope. A failed resolution (missing root) logs and leaves the
        // unscoped bridge — fail closed, never widen.
        if !is_remote
            && kit
                .permission
                .as_ref()
                .is_some_and(|b| b.auto_grant_worktree_root)
        {
            if let Some(root) = crate::permissions::worktree_scope_root(&pre.cwd, &agent_cwd) {
                match crate::permissions::scope_bridge_to_worktree(&mut kit.permission, &root) {
                    Ok(Some(canonical)) => crate::log_lifecycle!(
                        info,
                        "[teams] auto-granted worktree scope {} to agent {}",
                        canonical.display(),
                        agent_id
                    ),
                    Ok(None) => {}
                    Err(e) => crate::log_lifecycle!(
                        warn,
                        "[teams] could not scope agent {} to worktree '{}': {}",
                        agent_id,
                        root.display(),
                        e
                    ),
                }
            }
        }
        Ok(SpawnDispatch {
            remote_target,
            remote_dispatcher,
            mesh_peers,
            mesh_server,
            agent: req.agent_snapshot.or_else(|| agent.as_deref().cloned()),
            agent_id: agent_id.to_string(),
            prompt: req.prompt,
            role: agent.as_deref().and_then(|a| {
                a.metadata
                    .get("role")
                    .cloned()
                    .or_else(|| Some(a.name.clone()))
            }),
            team_task: req.team_task,
            session_id: agent
                .as_deref()
                .and_then(|a| a.session_id.clone())
                .unwrap_or_else(|| format!("team-{}-{agent_id}", pre.team_id)),
            team_id: pre.team_id.clone(),
            model: self.default_model.clone(),
            cwd: agent_cwd,
            remote_cwd,
            project_slug,
            isolate_worktrees: pre.is_isolated,
            base_ref: pre.base_ref.clone(),
            target_branch: pre.target_branch.clone(),
            policy: Self::build_agent_policy(&pre.team_policy, agent.as_deref()),
            deliverables,
            catalog: req.catalog.or_else(|| kit.catalog.clone()),
            api_client: Arc::clone(&self.api_client),
            tools: self.tools.resolve_without(SUBAGENT_EXCLUDED_TOOLS),
            abort_rx,
            kit,
            event_tx: self.event_tx.clone(),
            budget: budget.clone(),
            trust_scope: self.trust_scope,
        })
    }
}
