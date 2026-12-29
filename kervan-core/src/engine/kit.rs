//! Shared engine resources for headless engines.
//!
//! [`HeadlessEngineKit`] bundles everything the interactive engine gets that
//! makes sense without a human attached — the skills/profile system prompt,
//! the model fallback chain, telemetry, trajectory recording, the live
//! memory store, caches and the daemon-wide tool-health tracker. It is
//! threaded into cron jobs, background tasks, team agents and sub-agents so
//! they run with the same capabilities instead of bare engines.
//!
//! The INTERACTIVE permission bridge is deliberately NOT part of the kit:
//! headless engines must never hang on a prompt. A HEADLESS bridge (see
//! [`PermissionBridge::headless`]) may be present via
//! [`HeadlessEngineKit::permission`] when the operator opts in through
//! `teams.tool_permissions` — it resolves tool rules against the daemon's
//! permission state, and an uncovered Ask still fails closed immediately
//! instead of prompting.

use std::sync::Arc;

use crate::engine::evolution::EvolutionEngine;
use crate::engine::file_cache::FileCache;
use crate::engine::memory::MemoryStore;
use crate::engine::query_engine::MicroCompactConfig;
use crate::engine::telemetry::collector::TelemetryCollector;
use crate::engine::tool_health::ToolHealthTracker;
use crate::engine::tool_result_store::ToolResultStore;

pub use super::mesh_handle_set::{MeshHandleSet, MeshHandleSnapshot};

/// Cloneable bundle of shared engine resources for headless engines.
#[derive(Clone)]
pub struct HeadlessEngineKit {
    /// Skills prompt fragment (memory is injected live per
    /// query via [`Self::memory_store`]).
    pub append_system_prompt: Option<String>,
    /// Lean append prompt for team sub-agents (#141): names-only skill
    /// list, WITHOUT the team-orchestration guidance
    /// block — sub-agents are leaf executors and cannot delegate.
    /// Selected by `select_subagent_append_prompt` when
    /// [`Self::lean_subagent_context`] is set; `None` = sub-agents fall
    /// back to [`Self::append_system_prompt`].
    pub append_system_prompt_subagent: Option<String>,
    /// When true (mirrors the `teams.lean_subagent_context` config default),
    /// team sub-agents receive [`Self::append_system_prompt_subagent`]
    /// instead of the full inherited prompt. `false` restores exact full
    /// inheritance.
    pub lean_subagent_context: bool,
    /// Model fallback chain and per-model retry budget.
    pub fallback_models: Vec<String>,
    pub max_retries_per_model: u32,
    /// Context window and compaction threshold, matching the interactive
    /// engine so token accounting behaves identically.
    pub context_window: u64,
    pub auto_compact_threshold_ratio: f64,
    /// Output token cap sent with each model request (default 16_384).
    pub max_tokens: u32,
    /// Micro-compact thresholds for clearing old large tool results.
    pub micro_compact: MicroCompactConfig,
    /// Per-query cost ceiling from the daemon config. None = the engine
    /// runs unbounded (cron jobs override with their own tighter limit).
    /// Token ceilings are a team-policy concern, not a kit one.
    pub max_budget_usd: Option<f64>,
    /// Telemetry recording (turn/session cost and usage trends).
    pub telemetry: Option<Arc<TelemetryCollector>>,
    /// Trajectory recording — headless runs become rateable via `/rate`.
    pub evolution: Option<Arc<EvolutionEngine>>,
    /// Live long-term memory (re-read per query, so MemoryTool writes made
    /// by one engine reach the others without a restart).
    pub memory_store: Option<Arc<MemoryStore>>,
    /// Daemon memory registry (#1367): prompt assembly resolves the
    /// merged global+project fragment for an engine's cwd through it.
    /// `None` = single-store prompt from [`Self::memory_store`] only.
    pub memory_stores: Option<Arc<crate::engine::memory::MemoryStoreRegistry>>,
    /// Shared file read cache (warmup preloads land here too).
    pub file_cache: Option<Arc<tokio::sync::Mutex<FileCache>>>,
    /// Oversized tool-result persistence (per-daemon store).
    pub tool_result_store: Option<Arc<ToolResultStore>>,
    /// Daemon-wide tool-health tracker: failure stats accumulate across
    /// every engine, and Disabled tools are blocked everywhere.
    pub tool_health: Arc<ToolHealthTracker>,
    /// Optional sessions directory override (defaults to ~/.kervan/sessions).
    pub sessions_dir: Option<std::path::PathBuf>,
    /// Environment override applied to every `git` invocation of a
    /// worktree merge (empty in production). Hermetic tests inject a
    /// fake `git` (e.g. a pre-2.38 `merge-tree` shim, #1152) through
    /// this instead of mutating the process-global `PATH`.
    pub merge_git_env: Vec<(String, String)>,
    /// Optional workspace project registry for multi-project resolution.
    pub project_registry: Option<Arc<crate::engine::projects::ProjectRegistry>>,
    /// Central catalog store for indexed artifacts, skills, prompts and plugins.
    pub catalog: Option<Arc<crate::engine::catalog::CatalogStore>>,
    /// Daemon-wide fleet event bus. Target-rooted dispatch catalogs attach it
    /// so deliverable events from cross-project teams still reach the
    /// daemon's federation listener.
    pub fleet_bus: Option<Arc<crate::engine::catalog::FleetEventBus>>,
    /// Conflict resolution policy for deliverables.
    pub conflict_policy: crate::engine::catalog::ConflictPolicy,
    /// Optional cron manager for periodic background tasks and reminders.
    pub cron: Option<Arc<crate::engine::cron::CronManager>>,
    /// Optional wake manager for event-driven session spawning. Task/team
    /// completion paths publish their terminal events through it.
    pub wake: Option<Arc<crate::engine::wake::WakeManager>>,
    /// Optional background task manager for querying and launching asynchronous jobs.
    pub task_manager: Option<Arc<crate::engine::task_manager::TaskManager>>,
    /// Non-interactive permission bridge for team sub-agents, resolved from
    /// the `teams.tool_permissions` knob at daemon startup. `None` (the
    /// default `read_only` policy) = sub-agents fail closed at their tools'
    /// own checks. NEVER the daemon's interactive bridge — headless engines
    /// must not prompt or park on the gate.
    pub permission: Option<crate::permissions::PermissionBridge>,
    /// Configured API call timeout in seconds.
    pub api_timeout_secs: Option<u64>,
    /// Late-bound fleet-mesh handles (transport server, discovery, peer
    /// registry, remote dispatcher). Shared across kit clones — bind any
    /// time, read at call time.
    pub mesh: MeshHandleSet,
    /// Federated search scatter shared by UnifiedSearchTool, the `/find` IPC
    /// path and the mesh router's Stream 0x08 leg. `None` = fleet mesh is
    /// disabled and mesh searches fail loud.
    pub mesh_search_scatter: Option<Arc<crate::mesh::search::FederatedSearchScatter>>,
}

impl HeadlessEngineKit {
    /// Minimal kit for tests: defaults everywhere, no real resources.
    pub fn for_test() -> Self {
        Self {
            append_system_prompt: None,
            append_system_prompt_subagent: None,
            lean_subagent_context: true,
            fallback_models: vec![],
            max_retries_per_model: 2,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            max_budget_usd: None,
            telemetry: None,
            evolution: None,
            memory_store: None,
            memory_stores: None,
            file_cache: None,
            tool_result_store: None,
            tool_health: Arc::new(ToolHealthTracker::new()),
            sessions_dir: None,
            merge_git_env: vec![],
            project_registry: None,
            catalog: None,
            fleet_bus: None,
            conflict_policy: crate::engine::catalog::ConflictPolicy::default(),
            cron: None,
            task_manager: None,
            wake: None,
            permission: None,
            api_timeout_secs: None,
            mesh: MeshHandleSet::default(),
            mesh_search_scatter: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a kit cloned BEFORE the mesh handles are bound must
    /// observe them AFTER binding, because both clones share the same
    /// late-bind cell. This is the exact daemon startup order — TeamTool
    /// clones the kit before the mesh server starts.
    #[test]
    fn mesh_handle_set_late_bind_visible_across_clones() {
        use async_trait::async_trait;
        struct NoopDispatcher;
        #[async_trait]
        impl crate::tools::builtins::remote_proxy::RemoteToolDispatcher for NoopDispatcher {
            fn local_node_urn(&self) -> String {
                "urn:kervan:node:dispatch-origin".to_string()
            }

            async fn dispatch(
                &self,
                _target_node_urn: &str,
                _request: crate::tools::builtins::remote_proxy::MetaToolRpcRequest,
            ) -> Result<
                crate::tools::builtins::remote_proxy::MetaToolRpcResponse,
                crate::tools::trait_def::ToolError,
            > {
                Err(crate::tools::trait_def::ToolError::ExecutionFailed(
                    "noop test dispatcher".to_string(),
                ))
            }
        }

        let kit = HeadlessEngineKit::for_test();
        let clone = kit.clone();
        assert!(kit.mesh.server().is_none());
        assert!(clone.mesh.remote_dispatcher().is_none());

        // Bind after the clone, exactly as main.rs does once the server starts.
        kit.mesh
            .set_remote_dispatcher(Some(Arc::new(NoopDispatcher)));

        // The pre-bind clone now sees the handle at call time.
        assert!(clone.mesh.remote_dispatcher().is_some());
        assert!(kit.mesh.remote_dispatcher().is_some());
        // Untouched slots stay None — no accidental cross-binding.
        assert!(clone.mesh.server().is_none());
        assert!(clone.mesh.discovery().is_none());
        assert!(clone.mesh.peers().is_none());
    }

    /// Router-only test stack (bind-failure shape: no server). The
    /// TempDir owns the registry file for the test's lifetime (#1077:
    /// the former temp_dir()+uuid path leaked on panic).
    fn router_only_stack() -> (crate::mesh::MeshStack, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let identity = crate::mesh::NodeIdentity::generate(Some("kit-bind-test".to_string()));
        let registry =
            crate::mesh::PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap();
        let router = crate::mesh::MeshStreamRouter::new(
            identity,
            Arc::new(tokio::sync::RwLock::new(registry)),
            None,
            None,
        );
        (
            crate::mesh::MeshStack::for_test(None, None, None, Some(router)),
            dir,
        )
    }

    /// (#960) A partial stack binds only the handles it has: the
    /// dispatcher derived from the router, with server/discovery/peers
    /// left `None` — visible to a pre-bind clone.
    #[test]
    fn bind_stack_partial_stack_binds_dispatcher_only() {
        let (stack, _dir) = router_only_stack();
        let kit = HeadlessEngineKit::for_test();
        let clone = kit.clone();

        kit.mesh.bind_stack(Some(Arc::new(stack)));

        assert!(clone.mesh.remote_dispatcher().is_some());
        assert!(clone.mesh.server().is_none());
        assert!(clone.mesh.discovery().is_none());
        assert!(clone.mesh.peers().is_none());
    }

    /// (#960) `bind_stack(None)` is a no-op, and `bind_stack_if_empty`
    /// never overwrites a handle that is already bound.
    #[test]
    fn bind_stack_none_noop_and_if_empty_preserves_preset() {
        use async_trait::async_trait;
        struct NoopDispatcher;
        #[async_trait]
        impl crate::tools::builtins::remote_proxy::RemoteToolDispatcher for NoopDispatcher {
            fn local_node_urn(&self) -> String {
                "urn:kervan:node:dispatch-origin".to_string()
            }

            async fn dispatch(
                &self,
                _target_node_urn: &str,
                _request: crate::tools::builtins::remote_proxy::MetaToolRpcRequest,
            ) -> Result<
                crate::tools::builtins::remote_proxy::MetaToolRpcResponse,
                crate::tools::trait_def::ToolError,
            > {
                Err(crate::tools::trait_def::ToolError::ExecutionFailed(
                    "noop test dispatcher".to_string(),
                ))
            }
        }

        let (stack, _dir) = router_only_stack();
        let kit = HeadlessEngineKit::for_test();

        kit.mesh.bind_stack(None);
        assert!(kit.mesh.remote_dispatcher().is_none());

        let preset: Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher> =
            Arc::new(NoopDispatcher);
        kit.mesh.set_remote_dispatcher(Some(Arc::clone(&preset)));
        kit.mesh.bind_stack_if_empty(Some(Arc::new(stack)));
        let bound = kit.mesh.remote_dispatcher().expect("preset preserved");
        assert!(Arc::ptr_eq(&preset, &bound));

        // (#1077) Empty-cell fill is pinned: bind_stack_if_empty on an
        // untouched set binds the stack (dispatcher derives from its
        // router), and a second if-empty bind never replaces it.
        let (stack2, _dir2) = router_only_stack();
        let fresh = HeadlessEngineKit::for_test();
        let stack2 = Arc::new(stack2);
        fresh.mesh.bind_stack_if_empty(Some(Arc::clone(&stack2)));
        assert!(fresh.mesh.remote_dispatcher().is_some());
        let snap = fresh.mesh.snapshot();
        assert!(Arc::ptr_eq(snap.stack().unwrap(), &stack2));
        let (stack3, _dir3) = router_only_stack();
        fresh.mesh.bind_stack_if_empty(Some(Arc::new(stack3)));
        let snap = fresh.mesh.snapshot();
        assert!(
            Arc::ptr_eq(snap.stack().unwrap(), &stack2),
            "if-empty must not replace a bound stack"
        );
    }
}
