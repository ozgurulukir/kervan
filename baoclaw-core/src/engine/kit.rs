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

/// Cloneable bundle of shared engine resources for headless engines.
#[derive(Clone)]
pub struct HeadlessEngineKit {
    /// Skills + user profile prompt fragment (memory is injected live per
    /// query via [`Self::memory_store`]).
    pub append_system_prompt: Option<String>,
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
    /// Shared file read cache (warmup preloads land here too).
    pub file_cache: Option<Arc<tokio::sync::Mutex<FileCache>>>,
    /// Oversized tool-result persistence (per-daemon store).
    pub tool_result_store: Option<Arc<ToolResultStore>>,
    /// Daemon-wide tool-health tracker: failure stats accumulate across
    /// every engine, and Disabled tools are blocked everywhere.
    pub tool_health: Arc<ToolHealthTracker>,
    /// Optional sessions directory override (defaults to ~/.baoclaw/sessions).
    pub sessions_dir: Option<std::path::PathBuf>,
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
    /// Optional daemon mesh transport server for fleet routing.
    pub mesh_server: Option<Arc<crate::mesh::MeshTransportServer>>,
    /// Optional LAN discovery manager for fleet peers.
    pub mesh_discovery: Option<Arc<crate::mesh::MeshDiscoveryManager>>,
    /// Optional shared peer registry handle for key verification.
    pub mesh_peers: Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>>,
    /// Optional custom remote tool dispatcher for cross-host execution.
    pub remote_dispatcher:
        Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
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
            file_cache: None,
            tool_result_store: None,
            tool_health: Arc::new(ToolHealthTracker::new()),
            sessions_dir: None,
            project_registry: None,
            catalog: None,
            fleet_bus: None,
            conflict_policy: crate::engine::catalog::ConflictPolicy::default(),
            cron: None,
            task_manager: None,
            wake: None,
            permission: None,
            api_timeout_secs: None,
            mesh_server: None,
            mesh_discovery: None,
            mesh_peers: None,
            remote_dispatcher: None,
            mesh_search_scatter: None,
        }
    }
}
