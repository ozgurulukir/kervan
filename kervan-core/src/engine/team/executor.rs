//! Team Executor for executing teams of sub-agents.
//!
//! This module provides the `TeamExecutor` struct which orchestrates the execution
//! of teams of sub-agents in parallel, sequence, or DAG mode.
//!
//! # Execution Modes
//!
//! - **Parallel**: All agents execute simultaneously, results are collected at the end.
//! - **Sequence**: Agents execute one after another, each receiving the previous result.
//! - **DAG**: Agents execute according to a dependency graph, with parallel execution
//!   of independent nodes.
//!
//! # Example
//!
//! ```rust,ignore
//! use kervan_core::engine::team::{TeamExecutor, AgentTeam, TeamMode};
//!
//! let executor = TeamExecutor::new(api_client, tools);
//! let team = AgentTeam::new("team-1", "Analyze codebase")
//!     .with_mode(TeamMode::Parallel);
//!
//! let result = executor.execute(team).await;
//! ```

use crate::engine::team::checkpoint::CheckpointGate;
use crate::engine::team::events::TeamEvent;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, watch, RwLock};
use tokio::task::JoinSet;

use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{EngineEvent, QueryEngine, QueryEngineConfig, ThinkingConfig};
use crate::engine::team::remote_dispatch::{
    annotate_locality, execute_remote_subagent_task, mark_attestation_outcome, RemoteSubagentTask,
};
use crate::engine::team::types::{
    AgentTeam, SubAgent, SubAgentStatus, TeamBudget, TeamMode, TeamStatus,
};
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::tools::trait_def::Tool;
use serde::{Deserialize, Serialize};

/// Error code the query loop raises when a resource budget (cost/tokens)
/// is exhausted. Orchestrators use it to re-dispatch surgically instead of
/// treating the death as a generic failure.
pub const BUDGET_EXCEEDED_CODE: &str = "budget_exceeded";

/// Error type for team execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Token spend recorded up to the failure. Without a partial record the
    /// team total under-reports the spend that produced zero work.
    #[serde(default)]
    pub tokens_used: u64,
    /// Cost spend recorded up to the failure (see `tokens_used`).
    #[serde(default)]
    pub cost_usd: f64,
}

impl std::fmt::Display for TeamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(ref agent_id) = self.agent_id {
            write!(f, "[{}] {}: {}", self.code, agent_id, self.message)
        } else {
            write!(f, "[{}]: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for TeamError {}

impl TeamError {
    /// Create a new TeamError with code and message.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            agent_id: None,
            tokens_used: 0,
            cost_usd: 0.0,
        }
    }

    /// Create a new TeamError associated with a specific agent.
    pub fn with_agent(
        code: impl Into<String>,
        agent_id: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            agent_id: Some(agent_id.into()),
            tokens_used: 0,
            cost_usd: 0.0,
        }
    }

    /// Attach the spend recorded up to the failure. The terminal `Result`
    /// that follows `EngineEvent::Error` carries the authoritative
    /// cumulative numbers; per-turn sums are the fallback when no `Result`
    /// arrives (e.g. the pump was cancelled by the wall-clock timeout).
    pub fn with_spend(mut self, tokens_used: u64, cost_usd: f64) -> Self {
        self.tokens_used = tokens_used;
        self.cost_usd = cost_usd;
        self
    }
}

/// Record `budget_exhausted: true` in the agent's metadata when it died at
/// its resource budget. The metadata flows into the team result and the
/// TeamTool output so orchestrators can re-dispatch with a narrower scope.
fn mark_budget_exhausted(agent: &mut SubAgent, error: &TeamError) {
    if error.code == BUDGET_EXCEEDED_CODE {
        agent
            .metadata
            .insert("budget_exhausted".to_string(), "true".to_string());
        agent.tokens_used = agent.tokens_used.max(error.tokens_used);
        agent.cost_usd = agent.cost_usd.max(error.cost_usd);
    }
}

/// Live team-spend ledger for one team run, shared by every agent of the run
/// through `Arc` counters (issue #162 item 6). Cents keep the cost
/// accumulator integral across threads. Each agent folds its spend in
/// exactly once — at the authoritative `EngineEvent::Result`, or as the
/// partial recorded by its abort/timeout/budget-trip path — so the ledger
/// is never double-counted. Checked before every spawn and at each turn
/// boundary of every agent pump.
#[derive(Clone)]
pub(crate) struct TeamBudgetGuard {
    max_cost_cents: Option<u64>,
    max_tokens: Option<u64>,
    spend_cents: Arc<AtomicU64>,
    spend_tokens: Arc<AtomicU64>,
}

impl TeamBudgetGuard {
    fn new(budget: &TeamBudget) -> Self {
        Self {
            max_cost_cents: budget.max_cost_usd.map(|usd| (usd * 100.0).round() as u64),
            max_tokens: budget.max_tokens,
            spend_cents: Arc::new(AtomicU64::new(0)),
            spend_tokens: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Fold one agent's spend into the shared ledger.
    fn record(&self, tokens: u64, cost_usd: f64) {
        self.spend_tokens.fetch_add(tokens, Ordering::Relaxed);
        self.spend_cents.fetch_add(
            (cost_usd * 100.0).round().max(0.0) as u64,
            Ordering::Relaxed,
        );
    }

    /// Breach reason when the shared spend (+ `pending_tokens` not yet folded
    /// in by the calling agent) has met or exceeded a cap. Cost checks see
    /// only recorded spend: an in-flight agent's cost lands at its terminal
    /// `Result`.
    fn breach_reason(&self, pending_tokens: u64) -> Option<String> {
        let tokens = self.spend_tokens.load(Ordering::Relaxed) + pending_tokens;
        if let Some(max) = self.max_tokens {
            if tokens >= max {
                return Some(format!(
                    "team token budget reached: {tokens} >= {max} tokens"
                ));
            }
        }
        let cents = self.spend_cents.load(Ordering::Relaxed);
        if let Some(max_cents) = self.max_cost_cents {
            if cents >= max_cents {
                return Some(format!(
                    "team cost budget reached: ${:.2} >= ${:.2}",
                    cents as f64 / 100.0,
                    max_cents as f64 / 100.0
                ));
            }
        }
        None
    }
}

/// Fold a completed agent run's authoritative spend into the team ledger.
/// Local pumps record at their `EngineEvent::Result`; this covers remote
/// runs (no local pump) and error-terminal runs at their join site.
fn record_agent_spend(
    guard: &TeamBudgetGuard,
    result: &Result<crate::engine::team::policy::AgentResult, TeamError>,
) {
    match result {
        Ok(r) => guard.record(
            r.usage
                .as_ref()
                .map(crate::engine::team::policy::AgentUsage::total)
                .unwrap_or(0),
            r.cost_usd,
        ),
        Err(e) => guard.record(e.tokens_used, e.cost_usd),
    }
}

/// Assemble the `TeamError` for a stashed `EngineEvent::Error`. The terminal
/// `Result` that follows the Error carries the authoritative cumulative
/// spend, so its totals win when they arrived; per-turn sums are the
/// fallback for error paths where no `Result` follows (cost then stays 0).
fn finalize_team_error(
    err: crate::engine::query_engine::EngineError,
    agent_id: &str,
    turn_tokens: u64,
    result_tokens: u64,
    result_cost: f64,
) -> TeamError {
    TeamError::with_agent(err.code, agent_id, err.message)
        .with_spend(turn_tokens.max(result_tokens), result_cost)
}

/// Tools strictly excluded from sub-agent toolsets.
///
/// Sub-agents inherit project Long-Term Memory as read-only and communicate findings
/// via `SharedState` (Blackboard). Mutating tools (`MemoryTool`, `Evolve` — the
/// self-improve builtin's registry name) as well as orchestration-level tools
/// (`TeamTool`, `AgentTool`, `ToolSearchTool`) are filtered out to enforce
/// anti-tamper single-writer integrity (`memory.jsonl`). Entries must match the
/// tools' registry `name()`s exactly — a stale name silently stops excluding.
pub const SUBAGENT_EXCLUDED_TOOLS: &[&str] = &[
    "TeamTool",
    "AgentTool",
    "ToolSearchTool",
    "MemoryTool",
    "Evolve",
];

/// One per-agent usage row for the 24C team rollup. Extracted from
/// `SubAgent` at the emit site so the pure aggregation below stays
/// testable without async team state.
pub(crate) struct AgentUsageRow {
    pub agent_id: String,
    pub status: &'static str,
    pub tokens_total: u64,
    pub cost_usd: f64,
}

/// Pure payload for the per-agent `task.completed` usage extras (24C adds
/// `model`, #161 adds `tool_calls`): single source of truth for the field
/// names the telemetry panel reads (and that `dispatch.remote` mirrors).
fn usage_extras_json(
    tokens_in: u64,
    tokens_out: u64,
    cost_usd: f64,
    duration_ms: u64,
    turns: u32,
    model: &str,
    tool_calls: u32,
) -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("tokens_in", serde_json::json!(tokens_in)),
        ("tokens_out", serde_json::json!(tokens_out)),
        ("cost_usd", serde_json::json!(cost_usd)),
        ("duration_ms", serde_json::json!(duration_ms)),
        ("turns", serde_json::json!(turns)),
        ("model", serde_json::json!(model)),
        ("tool_calls", serde_json::json!(tool_calls)),
    ]
}

/// Pure team-rollup computation (24C): sums the per-agent rows into the one
/// `task.completed` line emitted under `agent="team-rollup"`. The token
/// in/out split is not aggregated at team level (`SubAgent` carries only
/// the combined `tokens_used`), so the rollup reports `tokens_total` plus a
/// per-agent one-liner array. `duration_ms` is omitted entirely when the
/// wall-clock stamps are missing or unparseable — a fabricated 0 would read
/// as "instant team".
fn rollup_fields(
    rows: &[AgentUsageRow],
    team_id: &str,
    success: bool,
    duration_ms: Option<u64>,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("rollup".into(), serde_json::json!(true));
    obj.insert("team_id".into(), serde_json::json!(team_id));
    obj.insert("success".into(), serde_json::json!(success));
    obj.insert("agents".into(), serde_json::json!(rows.len()));
    obj.insert(
        "tokens_total".into(),
        serde_json::json!(rows.iter().map(|r| r.tokens_total).sum::<u64>()),
    );
    obj.insert(
        "cost_usd".into(),
        serde_json::json!(rows.iter().map(|r| r.cost_usd).sum::<f64>()),
    );
    if let Some(ms) = duration_ms {
        obj.insert("duration_ms".into(), serde_json::json!(ms));
    }
    obj.insert(
        "agents_detail".into(),
        serde_json::json!(rows
            .iter()
            .map(|r| {
                serde_json::json!({
                    "agent": r.agent_id,
                    "status": r.status,
                    "tokens": r.tokens_total,
                    "cost_usd": r.cost_usd,
                })
            })
            .collect::<Vec<_>>()),
    );
    serde_json::Value::Object(obj)
}

/// Budget-less teams inherit the configured default cost cap
/// (`teams.max_total_budget_usd`) — before live enforcement, the cost/token
/// caps were decorative for teams that reached the executor without a budget
/// (issue #162 item 6). The injected budget carries no wall-clock cap, so
/// teams without one keep their unbounded wall-clock behavior; an explicit
/// team budget (including a deliberate tokens-only one) is never overridden.
/// Pure so the injection contract is unit-testable without running a team.
fn resolve_team_budget(team: &mut AgentTeam, default_cost_usd: f64) {
    if team.budget.is_none() {
        team.budget = Some(TeamBudget {
            max_cost_usd: Some(default_cost_usd),
            max_tokens: None,
            max_time_secs: None,
        });
    }
}

/// Assemble the `TeamError` for a team-budget trip inside an agent pump
/// (mid-run TurnEnd check). Pure so the observable contract — the shared
/// `budget_exceeded` code plus the partial spend — stays pinned.
fn team_budget_trip_error(
    agent_id: &str,
    reason: String,
    turn_tokens: u64,
    cost_usd: f64,
) -> TeamError {
    TeamError::with_agent(BUDGET_EXCEEDED_CODE, agent_id, reason).with_spend(turn_tokens, cost_usd)
}

/// Wall-clock milliseconds between the team's RFC3339 `started_at` and
/// `completed_at` stamps; `None` when either stamp is missing or unparseable.
fn wall_duration_ms(started_at: &Option<String>, completed_at: &Option<String>) -> Option<u64> {
    let start = chrono::DateTime::parse_from_rfc3339(started_at.as_ref()?).ok()?;
    let end = chrono::DateTime::parse_from_rfc3339(completed_at.as_ref()?).ok()?;
    Some((end - start).num_milliseconds().max(0) as u64)
}

/// Pure 24C team-rollup event builder: ONE `task.completed` line per team
/// execution under `agent="team-rollup"`. No emit, no knob — callers decide
/// whether the event reaches the feed, so tests stay hermetic.
fn team_rollup_event(team: &AgentTeam, success: bool) -> FeedEvent {
    let rows: Vec<AgentUsageRow> = team
        .agents
        .iter()
        .map(|a| AgentUsageRow {
            agent_id: a.id.clone(),
            status: match a.status {
                SubAgentStatus::Pending => "pending",
                SubAgentStatus::Running => "running",
                SubAgentStatus::Completed => "completed",
                SubAgentStatus::Failed => "failed",
                SubAgentStatus::Skipped => "skipped",
            },
            tokens_total: a.tokens_used,
            cost_usd: a.cost_usd,
        })
        .collect();
    let duration_ms = wall_duration_ms(&team.started_at, &team.completed_at);
    let mut event = FeedEvent::new(EventKind::TaskCompleted)
        .agent("team-rollup")
        .reason(format!("team {} rollup", team.id));
    let fields = rollup_fields(&rows, &team.id, success, duration_ms);
    if let Some(obj) = fields.as_object() {
        for (key, value) in obj {
            event = event.extra(key, value.clone());
        }
    }
    event
}

/// Result of a team execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamResult {
    /// The team that was executed.
    pub team: AgentTeam,
    /// Whether execution was successful.
    pub success: bool,
    /// Error message if execution failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Duration of execution in milliseconds.
    pub duration_ms: u64,
}

/// Configuration for creating a new team.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamConfig {
    /// Human-readable name for the team.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Execution mode.
    #[serde(default)]
    pub mode: TeamMode,
    /// Budget constraints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<TeamBudget>,
    /// Working directory for the team.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Model to use for sub-agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Maximum turns per sub-agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// Execution policy for tool permissions and budget control.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::engine::team::policy::TeamPolicy>,
    /// Worktree isolation configuration for parallel tasks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::engine::team::worktree::WorktreeConfig>,
}

impl Default for TeamConfig {
    fn default() -> Self {
        Self {
            name: None,
            mode: TeamMode::Parallel,
            budget: None,
            cwd: None,
            model: None,
            max_turns: Some(crate::engine::team::policy::default_max_turns()),
            policy: None,
            worktree: None,
        }
    }
}

impl TeamConfig {
    /// Enable or disable ephemeral worktree isolation for parallel tasks.
    pub fn with_worktree_isolation(mut self, enabled: bool) -> Self {
        let mut wt = self.worktree.unwrap_or_default();
        wt.enabled = enabled;
        self.worktree = Some(wt);
        self
    }

    /// Set custom git author for worktree operations.
    pub fn with_git_author(mut self, name: Option<String>, email: Option<String>) -> Self {
        let mut wt = self.worktree.unwrap_or_default();
        wt.git_author = Some(crate::engine::team::worktree::GitAuthorConfig { name, email });
        self.worktree = Some(wt);
        self
    }

    /// Set merge strategy for integrating worktree branches.
    pub fn with_merge_strategy(
        mut self,
        strategy: crate::engine::team::worktree::GitMergeStrategy,
    ) -> Self {
        let mut wt = self.worktree.unwrap_or_default();
        wt.merge_strategy = strategy;
        self.worktree = Some(wt);
        self
    }
}

/// Manages teams of sub-agents and their execution.
pub struct TeamExecutor {
    /// API client for creating sub-agent engines.
    api_client: Arc<UnifiedClient>,
    /// Tools available to sub-agents.
    tools: crate::tools::registry::ToolSource,
    /// Active teams being managed.
    teams: Arc<RwLock<HashMap<String, AgentTeam>>>,
    /// Abort handles for running teams.
    abort_handles: Arc<RwLock<HashMap<String, watch::Sender<bool>>>>,
    /// Default working directory.
    default_cwd: PathBuf,
    /// Default model.
    default_model: String,
    /// Shared engine resources for sub-agent engines (prompt, fallback
    /// chain, telemetry, evolution, memory, caches, tool health).
    pub(crate) kit: crate::engine::kit::HeadlessEngineKit,
    /// Default policy for team execution.
    default_policy: crate::engine::team::policy::TeamPolicy,
    /// Optional event broadcaster for streaming lifecycle events.
    event_tx: Option<broadcast::Sender<TeamEvent>>,
    /// Optional checkpoint gate for interactive pausing and state injection.
    checkpoint_gate: Option<CheckpointGate>,
    /// Optional external abort sender.
    abort_tx: Option<watch::Sender<bool>>,
    /// Optional peer registry handle for distributed routing.
    pub(crate) mesh_peers: Option<Arc<RwLock<crate::mesh::PeerRegistry>>>,
    /// Optional custom remote tool dispatcher for cross-host execution.
    pub(crate) remote_dispatcher:
        Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
    /// Optional explicitly injected node capability pool (for testing or overrides).
    pub(crate) node_capability_pool: Option<Vec<crate::engine::team::remote::RemoteNodeCapability>>,
    /// 24C telemetry knob (`teams.telemetry_emit`, default true): gates the
    /// ONE team-rollup `task.completed` feed line per team close. The
    /// per-agent 24A feed events stay unconditionally on. Held per-executor
    /// (not a process global) so tests stay hermetic.
    telemetry_emit: bool,
    /// Default cost cap (`teams.max_total_budget_usd`) applied to teams that
    /// reach `execute()` without a budget. Construction sites holding
    /// `TeamsConfig` wire the operator's value; the rest get the compiled
    /// default.
    default_team_budget_usd: f64,
    /// Workspace trust scope resolved by the caller's per-spawn gate (see
    /// `engine::trust`). Stamped onto every sub-agent's permission bridge so
    /// a read-only trusted workspace denies mutating tools inside team
    /// agents too — the same consumption point the interactive session uses.
    /// `Unchecked` (the default) = the gate did not evaluate this spawn:
    /// zero behavior delta.
    trust_scope: crate::engine::trust::TrustScopeStatus,
}

impl TeamExecutor {
    /// Stamp the caller's workspace trust scope onto a kit clone for agent
    /// execution. See [`Self::trust_scope`].
    pub(crate) fn kit_with_trust_scope(&self) -> crate::engine::kit::HeadlessEngineKit {
        let mut kit = self.kit.clone();
        if let Some(bridge) = kit.permission.as_mut() {
            bridge.trust_scope = self.trust_scope;
        }
        kit
    }

    /// Seed the workspace trust scope resolved by the caller's per-spawn
    /// gate. See the [`Self::trust_scope`] field docs.
    pub fn with_trust_scope(mut self, scope: crate::engine::trust::TrustScopeStatus) -> Self {
        self.trust_scope = scope;
        self
    }

    /// Create a new TeamExecutor.
    pub fn new(
        api_client: Arc<UnifiedClient>,
        tools: Vec<Arc<dyn Tool>>,
        default_cwd: PathBuf,
        default_model: String,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            api_client,
            tools: crate::tools::registry::ToolSource::Static(tools),
            teams: Arc::new(RwLock::new(HashMap::new())),
            abort_handles: Arc::new(RwLock::new(HashMap::new())),
            default_cwd,
            default_model,
            kit,
            default_policy: crate::engine::team::policy::TeamPolicy::default(),
            event_tx: None,
            checkpoint_gate: None,
            abort_tx: None,
            mesh_peers: None,
            remote_dispatcher: None,
            node_capability_pool: None,
            telemetry_emit: true,
            default_team_budget_usd: Self::compiled_default_team_budget(),
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        }
    }

    /// Set an event sender for streaming lifecycle events.
    pub fn with_event_sender(mut self, tx: broadcast::Sender<TeamEvent>) -> Self {
        self.event_tx = Some(tx);
        self
    }

    /// Wire the default team cost cap (`teams.max_total_budget_usd`) from the
    /// caller's `TeamsConfig`; construction sites without config keep the
    /// compiled default.
    pub fn with_default_team_budget_usd(mut self, usd: f64) -> Self {
        self.default_team_budget_usd = usd;
        self
    }

    /// Compiled fallback for the default team cost cap, mirroring
    /// `TeamsConfig::default().max_total_budget_usd` so unwired construction
    /// sites behave like an untouched config.
    fn compiled_default_team_budget() -> f64 {
        crate::config::TeamsConfig::default().max_total_budget_usd
    }

    /// Set a checkpoint gate for step-by-step and interactive control.
    pub fn with_checkpoint_gate(mut self, gate: CheckpointGate) -> Self {
        self.checkpoint_gate = Some(gate);
        self
    }

    /// Set an external abort sender handle.
    pub fn with_abort_sender(mut self, tx: watch::Sender<bool>) -> Self {
        self.abort_tx = Some(tx);
        self
    }

    /// Set a peer registry handle for resolving remote mesh peer public keys.
    pub fn with_mesh_peers(mut self, peers: Arc<RwLock<crate::mesh::PeerRegistry>>) -> Self {
        self.mesh_peers = Some(peers);
        self
    }

    /// Set a remote tool dispatcher for executing tasks on remote nodes.
    pub fn with_remote_dispatcher(
        mut self,
        dispatcher: Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>,
    ) -> Self {
        self.remote_dispatcher = Some(dispatcher);
        self
    }

    /// Set an explicit node capability pool for remote node selection.
    pub fn with_node_capability_pool(
        mut self,
        pool: Vec<crate::engine::team::remote::RemoteNodeCapability>,
    ) -> Self {
        self.node_capability_pool = Some(pool);
        self
    }

    /// Live-catalog variant: each spawned agent snapshots the registry.
    pub fn with_registry(
        api_client: Arc<UnifiedClient>,
        registry: crate::tools::registry::ToolRegistryHandle,
        default_cwd: PathBuf,
        default_model: String,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            api_client,
            tools: crate::tools::registry::ToolSource::Registry(registry),
            teams: Arc::new(RwLock::new(HashMap::new())),
            abort_handles: Arc::new(RwLock::new(HashMap::new())),
            default_cwd,
            default_model,
            kit,
            default_policy: crate::engine::team::policy::TeamPolicy::default(),
            event_tx: None,
            checkpoint_gate: None,
            abort_tx: None,
            mesh_peers: None,
            remote_dispatcher: None,
            node_capability_pool: None,
            telemetry_emit: true,
            default_team_budget_usd: Self::compiled_default_team_budget(),
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        }
    }

    /// Create a TeamExecutor with a custom default policy.
    pub fn with_policy(
        api_client: Arc<UnifiedClient>,
        tools: Vec<Arc<dyn Tool>>,
        default_cwd: PathBuf,
        default_model: String,
        default_policy: crate::engine::team::policy::TeamPolicy,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            api_client,
            tools: crate::tools::registry::ToolSource::Static(tools),
            teams: Arc::new(RwLock::new(HashMap::new())),
            abort_handles: Arc::new(RwLock::new(HashMap::new())),
            default_cwd,
            default_model,
            default_policy,
            kit,
            event_tx: None,
            checkpoint_gate: None,
            abort_tx: None,
            mesh_peers: None,
            remote_dispatcher: None,
            node_capability_pool: None,
            telemetry_emit: true,
            default_team_budget_usd: Self::compiled_default_team_budget(),
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        }
    }

    /// Create a new team with the given task and configuration.
    ///
    /// This creates the team structure but does not start execution.
    /// Use `execute()` to start execution.
    pub async fn create_team(
        &self,
        task: String,
        config: TeamConfig,
    ) -> Result<AgentTeam, TeamError> {
        let team_id = uuid::Uuid::new_v4().to_string()[..8].to_string();

        let mut team = AgentTeam::new(team_id.clone(), task);

        if let Some(name) = config.name {
            team = team.with_name(name);
        }

        team.mode = config.mode;

        if let Some(budget) = config.budget {
            team.budget = Some(budget);
        }

        if let Some(cwd) = config.cwd {
            team.cwd = Some(cwd);
        } else {
            team.cwd = Some(self.default_cwd.to_string_lossy().to_string());
        }

        team.worktree = config.worktree;

        // Store policy in team metadata
        if let Some(policy) = config.policy {
            team.shared_state.set(
                "policy",
                serde_json::to_value(&policy).unwrap_or(serde_json::json!(null)),
            );
        } else {
            // Use default policy
            team.shared_state.set(
                "policy",
                serde_json::to_value(&self.default_policy).unwrap_or(serde_json::json!(null)),
            );
        }

        // Store max_turns if specified
        if let Some(max_turns) = config.max_turns {
            team.shared_state
                .set("max_turns", serde_json::json!(max_turns));
        }

        // Store the team
        self.teams.write().await.insert(team_id, team.clone());

        Ok(team)
    }

    /// Add sub-agents to a team for parallel execution.
    ///
    /// Creates `count` agents with the same prompt prefix.
    pub async fn add_parallel_agents(
        &self,
        team: &mut AgentTeam,
        count: usize,
        prompt_prefix: &str,
    ) -> Result<(), TeamError> {
        if team.status != TeamStatus::Pending {
            return Err(TeamError::new(
                "invalid_state",
                format!(
                    "Team is already {} and cannot accept new agents",
                    team.status
                ),
            ));
        }

        team.create_parallel_agents(count, prompt_prefix);

        // Update stored team
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        Ok(())
    }

    /// Add a sub-agent to a team.
    pub async fn add_agent(&self, team: &mut AgentTeam, agent: SubAgent) -> Result<(), TeamError> {
        if team.status != TeamStatus::Pending {
            return Err(TeamError::new(
                "invalid_state",
                format!(
                    "Team is already {} and cannot accept new agents",
                    team.status
                ),
            ));
        }

        team.add_agent(agent);

        // Update stored team
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        Ok(())
    }

    /// 24C telemetry knob override (`teams.telemetry.emit`). Default true;
    /// wired from config at the executor construction sites that hold
    /// `TeamsConfig`.
    pub fn with_telemetry_emit(mut self, enabled: bool) -> Self {
        self.telemetry_emit = enabled;
        self
    }

    /// 24C telemetry: ONE `task.completed` rollup line per team close under
    /// `agent="team-rollup"`, gated by `teams.telemetry_emit` (held on the
    /// executor, not a process global). The per-agent 24A feed events stay
    /// unconditionally on.
    fn emit_team_rollup(&self, team: &AgentTeam, success: bool) {
        if !self.telemetry_emit {
            return;
        }
        emit_global(team_rollup_event(team, success));
    }

    /// Terminal team close: stamps completion (`fail`/`complete`) and emits
    /// exactly one telemetry rollup. Every close path — normal completion,
    /// timeout, preflight failure, operator abort — funnels through here so
    /// no run ends unaccounted on the feed.
    fn close_team(&self, team: &mut AgentTeam, error: Option<&str>) -> bool {
        let success = match error {
            Some(err) => {
                team.fail(err);
                false
            }
            None => {
                team.complete();
                true
            }
        };
        self.emit_team_rollup(team, success);
        success
    }

    /// Execute a team.
    ///
    /// The execution mode (parallel, sequence, dag) is determined by `team.mode`.
    pub async fn execute(&self, mut team: AgentTeam) -> TeamResult {
        let start_time = std::time::Instant::now();
        team.bind_agent_sessions();

        // Validate team has agents
        if team.agents.is_empty() {
            return TeamResult {
                team,
                success: false,
                error: Some("Team has no agents to execute".to_string()),
                duration_ms: start_time.elapsed().as_millis() as u64,
            };
        }

        // Check if team can be started
        if team.status != TeamStatus::Pending {
            let status = team.status.clone();
            return TeamResult {
                team,
                success: false,
                error: Some(format!("Team is already {}", status)),
                duration_ms: start_time.elapsed().as_millis() as u64,
            };
        }

        // Create or reuse abort handle
        let (abort_tx, abort_rx) = if let Some(ref tx) = self.abort_tx {
            (tx.clone(), tx.subscribe())
        } else {
            watch::channel(false)
        };
        self.abort_handles
            .write()
            .await
            .insert(team.id.clone(), abort_tx.clone());

        // Budget-less teams inherit the configured default cost cap
        // (`teams.max_total_budget_usd`) here at the executor entry
        // (issue #162 item 6); see `resolve_team_budget`.
        resolve_team_budget(&mut team, self.default_team_budget_usd);
        let budget_guard = TeamBudgetGuard::new(
            team.budget
                .as_ref()
                .expect("resolve_team_budget guarantees a budget"),
        );

        // Start the team
        team.start();
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        // Emit team/started event
        let wave_count = match team.mode {
            TeamMode::Parallel => 1,
            TeamMode::Sequence => team.agents.len(),
            TeamMode::Dag => crate::engine::team::scheduler::DagScheduler::from_team(&team)
                .and_then(|mut s| {
                    s.build()?;
                    s.execution_waves()
                })
                .map(|w| w.len())
                .unwrap_or(1),
        };
        if let Some(ref tx) = self.event_tx {
            let _ = tx.send(TeamEvent::Started {
                team_id: team.id.clone(),
                mode: team.mode.to_string(),
                agent_count: team.agents.len(),
                wave_count,
            });
        }

        // Execute based on mode with optional team-total wall-clock deadline
        let max_time = team.budget.as_ref().and_then(|b| b.max_time_secs);
        let result = if let Some(secs) = max_time {
            let abort_tx_clone = abort_tx.clone();
            let team_id = team.id.clone();
            let team_clone = team.clone();
            let mode = team.mode.clone();
            match tokio::time::timeout(std::time::Duration::from_secs(secs), async {
                match mode {
                    TeamMode::Parallel => self.execute_parallel(team, abort_rx, budget_guard).await,
                    TeamMode::Sequence => self.execute_sequence(team, abort_rx, budget_guard).await,
                    TeamMode::Dag => self.execute_dag(team, abort_rx, budget_guard).await,
                }
            })
            .await
            {
                Ok(res) => res,
                Err(_) => {
                    let _ = abort_tx_clone.send(true);
                    let mut timed_out_team =
                        self.get_team_status(&team_id).await.unwrap_or(team_clone);
                    let err_msg = format!("Team execution timed out after {}s", secs);
                    self.close_team(&mut timed_out_team, Some(&err_msg));
                    self.teams
                        .write()
                        .await
                        .insert(team_id, timed_out_team.clone());
                    TeamResult {
                        team: timed_out_team,
                        success: false,
                        error: Some(err_msg),
                        duration_ms: start_time.elapsed().as_millis() as u64,
                    }
                }
            }
        } else {
            match team.mode {
                TeamMode::Parallel => self.execute_parallel(team, abort_rx, budget_guard).await,
                TeamMode::Sequence => self.execute_sequence(team, abort_rx, budget_guard).await,
                TeamMode::Dag => self.execute_dag(team, abort_rx, budget_guard).await,
            }
        };

        // Clean up abort handle
        self.abort_handles.write().await.remove(&result.team.id);

        let duration_ms = start_time.elapsed().as_millis() as u64;

        // Team completion hook: tag agent sessions with terminal timestamp and upsert to registry
        let now = chrono::Utc::now().to_rfc3339();
        let sessions_dir = self
            .kit
            .sessions_dir
            .clone()
            .unwrap_or_else(crate::engine::session_persistence::default_sessions_dir);
        let cwd_str = result
            .team
            .cwd
            .clone()
            .unwrap_or_else(|| self.default_cwd.to_string_lossy().to_string());
        for agent in &result.team.agents {
            if let Some(ref sid) = agent.session_id {
                let _ = crate::engine::session_persistence::upsert_registry_entry_with_type(
                    &sessions_dir,
                    sid,
                    &cwd_str,
                    &result.team.created_at,
                    &now,
                    crate::engine::session_persistence::SessionType::TeamAgent,
                    Some(result.team.id.clone()),
                );
            }
        }

        // Emit team/completed event
        if let Some(ref tx) = self.event_tx {
            let summary = result.team.summary();
            let _ = tx.send(TeamEvent::Completed {
                team_id: result.team.id.clone(),
                success: result.success,
                total_tokens: result.team.total_tokens,
                total_cost_usd: result.team.total_cost_usd,
                summary: Some(serde_json::to_string(&summary).unwrap_or_default()),
            });
        }

        // Event-driven wake: terminal team states feed the daemon's wake
        // subscriptions (teams were silent unless polled). A dispatch-scoped
        // `wake_completion_hook` (stashed by TeamTool) redirects the wake:
        // an exact subscription name triggers only that subscription, any
        // other text runs as an inline follow-up — mirroring TaskTool's
        // `on_completion` semantics.
        if let Some(ref wake) = self.kit.wake {
            let team_label = result
                .team
                .name
                .clone()
                .unwrap_or_else(|| format!("team {}", result.team.id));
            // The outcome is model-generated text headed into a follow-up
            // prompt; cap it like the background-task path does.
            let raw_summary = result
                .error
                .clone()
                .or_else(|| result.team.agents.first().and_then(|a| a.result.clone()))
                .unwrap_or_else(|| {
                    if result.success {
                        "all agents finished".to_string()
                    } else {
                        "team finished with failures".to_string()
                    }
                });
            let summary_text: String = raw_summary
                .chars()
                .take(crate::engine::wake::FOLLOWUP_SNIPPET_CHARS)
                .collect();
            let event = crate::engine::wake::WakeEvent {
                kind: "team.completed".to_string(),
                source: team_label.clone(),
                summary: format!(
                    "{}: {} ({} agents, ${:.4})",
                    result.team.id,
                    if result.success { "success" } else { "failed" },
                    result.team.agents.len(),
                    result.team.total_cost_usd
                ),
                payload: serde_json::json!({
                    "team_id": result.team.id,
                    "success": result.success,
                    "mode": result.team.mode.to_string(),
                    "agents": result.team.agents.len(),
                    "total_tokens": result.team.total_tokens,
                    "total_cost_usd": result.team.total_cost_usd,
                    "summary": summary_text,
                }),
            };
            let hook = result
                .team
                .metadata
                .get(crate::engine::wake::WAKE_COMPLETION_HOOK_KEY)
                .map(|h| h.trim())
                .filter(|h| !h.is_empty());
            if let Some(hook) = hook {
                let follow_up = format!(
                    "{}\n\n---\nTeam \"{}\" ({}) finished: {}.\n\nOutcome summary:\n{}",
                    hook, team_label, result.team.id, event.summary, summary_text
                );
                crate::engine::wake::dispatch_completion_hook(
                    wake,
                    event,
                    hook,
                    follow_up,
                    team_label,
                    result.team.cwd.clone(),
                )
                .await;
            } else {
                Arc::clone(wake).publish(event).await;
            }
        }

        TeamResult {
            team: result.team,
            success: result.success,
            error: result.error,
            duration_ms,
        }
    }

    /// Execute all agents in parallel.
    ///
    /// All agents start simultaneously and execute independently.
    /// Results are collected as agents complete.
    async fn execute_parallel(
        &self,
        mut team: AgentTeam,
        abort_rx: watch::Receiver<bool>,
        budget: TeamBudgetGuard,
    ) -> TeamResult {
        let shared_state = Arc::new(RwLock::new(team.shared_state.clone()));
        let team_id = team.id.clone();
        let cwd = team
            .cwd
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_cwd.clone());

        // Get team policy
        let team_policy = self.get_team_policy(&team);

        let is_isolated = team.is_worktree_isolated();
        let target_branch = if is_isolated {
            if !crate::engine::team::worktree::WorktreeManager::is_git_repo(&cwd).await {
                let err_msg = format!(
                    "Cannot use worktree isolation because '{}' is not a git repository. To fix, run 'git init' or disable isolate_worktrees.",
                    cwd.display()
                );
                self.close_team(&mut team, Some(&err_msg));
                return TeamResult {
                    team,
                    success: false,
                    error: Some(err_msg),
                    duration_ms: 0,
                };
            }
            match crate::engine::team::worktree::WorktreeManager::get_current_branch(&cwd).await {
                Ok(b) => Some(b),
                Err(e) => {
                    let err_msg = format!(
                        "Failed to resolve current git branch for worktree isolation: {}",
                        e
                    );
                    self.close_team(&mut team, Some(&err_msg));
                    return TeamResult {
                        team,
                        success: false,
                        error: Some(err_msg),
                        duration_ms: 0,
                    };
                }
            }
        } else {
            None
        };
        let base_ref = team.worktree.as_ref().and_then(|w| w.base_ref.clone());
        let git_author = team.worktree.as_ref().and_then(|w| w.git_author.clone());
        let merge_strategy = team
            .worktree
            .as_ref()
            .map(|w| w.merge_strategy)
            .unwrap_or_default();

        // Capture base versions for all deliverables before execution
        for agent in team.agents.iter_mut() {
            Self::capture_deliverable_base_version(&cwd, agent, &self.kit.catalog).await;
        }

        // Collect agent info for parallel execution
        let agent_info: Vec<(String, String, Option<String>, String)> = team
            .agents
            .iter()
            .map(|a| {
                let role = a
                    .metadata
                    .get("role")
                    .cloned()
                    .or_else(|| Some(a.name.clone()));
                let sid = a
                    .session_id
                    .clone()
                    .unwrap_or_else(|| format!("team-{}-{}", team.id, a.id));
                (a.id.clone(), a.prompt.clone(), role, sid)
            })
            .collect();
        let team_task = Some(team.task.clone());

        // Emit wave started (wave 0)
        let agent_ids: Vec<String> = agent_info.iter().map(|(id, _, _, _)| id.clone()).collect();
        if let Some(ref tx) = self.event_tx {
            let _ = tx.send(TeamEvent::WaveStarted {
                team_id: team.id.clone(),
                wave_index: 0,
                agent_ids: agent_ids.clone(),
            });
        }
        let wave_start_time = std::time::Instant::now();

        let node_pool = self.build_node_capability_pool().await;
        let project_slug =
            crate::engine::catalog::NamingTemplateEngine::detect_project_slug(&cwd).await;

        // Pre-flight: resolve locality for every parallel agent before creating worktrees
        // or spawning, so one unresolved affinity cannot strand half-spawned work.
        let mut remote_targets: HashMap<
            String,
            Option<crate::engine::team::remote::RemoteNodeCapability>,
        > = HashMap::new();
        for (agent_id, _, _, _) in &agent_info {
            if let Some(agent) = team.get_agent(agent_id) {
                match self.evaluate_agent_locality(agent, &node_pool) {
                    // Worktree-isolated teams may dispatch remotely: the executing
                    // node materializes the ephemeral worktree (remote worktree
                    // contract, Stream 0x05 subagent_task).
                    Ok(target) => {
                        remote_targets.insert(agent_id.clone(), target);
                    }
                    Err(e) => {
                        let err_msg = e.message.clone();
                        if let Some(a) = team.get_agent_mut(agent_id) {
                            a.fail(err_msg.clone());
                        }
                        self.close_team(&mut team, Some(&err_msg));
                        return TeamResult {
                            team,
                            success: false,
                            error: Some(err_msg),
                            duration_ms: wave_start_time.elapsed().as_millis() as u64,
                        };
                    }
                }
            }
        }

        // Use JoinSet for concurrent execution
        let mut join_set = JoinSet::new();
        let mut any_failed = false;

        for (agent_id, prompt, role, sid) in agent_info {
            // Live team-budget enforcement: once the shared spend has met a
            // cap, later spawns are denied instead of burning further
            // (issue #162 item 6).
            if let Some(reason) = budget.breach_reason(0) {
                if let Some(agent) = team.get_agent_mut(&agent_id) {
                    agent.skip(reason.clone());
                }
                if let Some(ref tx) = self.event_tx {
                    let _ = tx.send(TeamEvent::Error {
                        team_id: team_id.clone(),
                        agent_id: Some(agent_id.clone()),
                        error: format!("spawn skipped: {reason}"),
                    });
                }
                any_failed = true;
                continue;
            }
            let remote_target = remote_targets
                .remove(&agent_id)
                .expect("pre-flight resolved locality for every agent");
            let is_remote = remote_target.is_some();

            if let Some(agent_mut) = team.get_agent_mut(&agent_id) {
                annotate_locality(agent_mut, remote_target.as_ref());
            }

            let api_client = Arc::clone(&self.api_client);
            let tools = self.tools.resolve_without(SUBAGENT_EXCLUDED_TOOLS);
            let cwd_clone = if is_isolated && !is_remote {
                match crate::engine::team::worktree::WorktreeManager::create_worktree(
                    &cwd,
                    &team_id,
                    &agent_id,
                    base_ref.as_deref(),
                )
                .await
                {
                    Ok(wt) => {
                        if let Some(agent) = team.get_agent_mut(&agent_id) {
                            agent.worktree_path = Some(wt.path.to_string_lossy().to_string());
                            agent.worktree_branch = Some(wt.branch_name.clone());
                        }
                        wt.path
                    }
                    Err(e) => {
                        let err_msg =
                            format!("Failed to create worktree for agent {}: {}", agent_id, e);
                        self.close_team(&mut team, Some(&err_msg));
                        return TeamResult {
                            team,
                            success: false,
                            error: Some(err_msg),
                            duration_ms: 0,
                        };
                    }
                }
            } else {
                cwd.clone()
            };
            let model = self.default_model.clone();
            let abort_rx_clone = abort_rx.clone();
            let agent_id_clone = agent_id.clone();
            let agent_policy = Self::build_agent_policy(&team_policy, team.get_agent(&agent_id));
            let kit = self.kit_with_trust_scope();
            let team_task_clone = team_task.clone();
            let team_id_clone = team.id.clone();
            let event_tx_clone = self.event_tx.clone();
            let (remote_dispatcher, mesh_peers, mesh_server) = self.remote_dispatch_handles();
            let agent_ref = team.get_agent(&agent_id).expect("agent exists").clone();
            let agent_deliverables = agent_ref.deliverables.clone();
            let agent_project_slug = project_slug.clone();
            let budget_guard = budget.clone();

            join_set.spawn(async move {
                let result = if let Some(peer) = remote_target {
                    let res = execute_remote_subagent_task(
                        remote_dispatcher,
                        mesh_peers,
                        mesh_server,
                        RemoteSubagentTask {
                            peer,
                            agent: agent_ref,
                            prompt,
                            role,
                            team_task: team_task_clone,
                            session_id: sid,
                            team_id: team_id_clone,
                            model,
                            cwd: cwd_clone.to_string_lossy().to_string(),
                            project_slug: agent_project_slug,
                            isolate_worktrees: is_isolated,
                            policy: Some(agent_policy.clone()),
                            deliverables: agent_deliverables,
                            catalog: kit.catalog.clone(),
                        },
                        abort_rx_clone,
                    )
                    .await;
                    // Remote agents have no local pump: their authoritative
                    // burn lands here so later spawn/turn checks see it.
                    record_agent_spend(&budget_guard, &res);
                    res
                } else {
                    Self::execute_single_agent(
                        api_client,
                        tools,
                        cwd_clone,
                        model,
                        prompt,
                        abort_rx_clone,
                        Some(agent_policy),
                        agent_id_clone.clone(),
                        kit,
                        role,
                        team_task_clone,
                        Some(sid),
                        Some(team_id_clone),
                        event_tx_clone,
                        Some(&budget_guard),
                    )
                    .await
                };

                (agent_id_clone, result)
            });
        }

        // Collect results
        while let Some(result) = join_set.join_next().await {
            match result {
                Ok((agent_id, agent_result)) => {
                    let (success, tokens, duration) = if let Some(agent) =
                        team.get_agent_mut(&agent_id)
                    {
                        mark_attestation_outcome(agent, agent_result.is_ok());
                        match agent_result {
                            Ok(result) => {
                                if result.success {
                                    let tokens =
                                        result.usage.as_ref().map(|u| u.total()).unwrap_or(0);
                                    let text = result.text.clone().unwrap_or_default();
                                    let agent_wt_dir =
                                        agent.worktree_path.as_ref().map(PathBuf::from);
                                    let effective_artifact_cwd =
                                        agent_wt_dir.as_deref().unwrap_or(&cwd);
                                    Self::maybe_persist_agent_artifact(
                                        effective_artifact_cwd,
                                        agent,
                                        &text,
                                        &result.files_written,
                                        &self.event_tx,
                                        &team_id,
                                        &self.kit.catalog,
                                        self.kit.conflict_policy,
                                        &self.kit.memory_store,
                                    )
                                    .await;
                                    if let Some(ref wt_dir) = agent_wt_dir {
                                        let commit_msg =
                                            format!("feat(team): task {} completed", agent_id);
                                        let _ = crate::engine::team::worktree::WorktreeManager::commit_task(
                                                wt_dir,
                                                &commit_msg,
                                                git_author.as_ref(),
                                            )
                                            .await;
                                    }
                                    agent.complete(text, tokens, result.cost_usd);
                                    (true, tokens, result.duration_ms)
                                } else {
                                    let err_text = result.error.clone().unwrap_or_default();
                                    Self::maybe_record_agent_failure_incident(
                                        agent,
                                        &err_text,
                                        &self.kit.catalog,
                                        &self.kit.memory_store,
                                    )
                                    .await;
                                    agent.fail(err_text);
                                    any_failed = true;
                                    (false, 0, result.duration_ms)
                                }
                            }
                            Err(e) => {
                                let err_text = e.message.clone();
                                Self::maybe_record_agent_failure_incident(
                                    agent,
                                    &err_text,
                                    &self.kit.catalog,
                                    &self.kit.memory_store,
                                )
                                .await;
                                mark_budget_exhausted(agent, &e);
                                agent.fail(err_text);
                                any_failed = true;
                                (false, e.tokens_used, 0)
                            }
                        }
                    } else {
                        (false, 0, 0)
                    };

                    if let Some(ref tx) = self.event_tx {
                        let _ = tx.send(TeamEvent::AgentCompleted {
                            team_id: team.id.clone(),
                            agent_id: agent_id.clone(),
                            success,
                            tokens,
                            duration_ms: duration,
                        });
                    }

                    // Update shared state
                    shared_state.write().await.set(
                        format!("agent_{}_complete", agent_id),
                        serde_json::json!(true),
                    );
                }
                Err(_e) => {
                    // Task panicked
                    any_failed = true;
                }
            }
        }

        // If worktree isolation is active, atomically merge all successful agent branches
        if let Some(ref target) = target_branch {
            let auto_merge = team.worktree.as_ref().map(|w| w.auto_merge).unwrap_or(true);
            if auto_merge {
                for agent in &mut team.agents {
                    if let (Some(branch), Some(wt_path)) =
                        (agent.worktree_branch.clone(), agent.worktree_path.clone())
                    {
                        let wt_buf = PathBuf::from(&wt_path);
                        if agent.status == SubAgentStatus::Completed {
                            match crate::engine::team::worktree::WorktreeManager::merge_task_branch(
                                &cwd,
                                target,
                                &branch,
                                merge_strategy,
                                git_author.as_ref(),
                            )
                            .await
                            {
                                Ok(crate::engine::team::worktree::MergeOutcome::FastForward {
                                    ..
                                })
                                | Ok(
                                    crate::engine::team::worktree::MergeOutcome::ThreeWaySuccess {
                                        ..
                                    },
                                )
                                | Ok(crate::engine::team::worktree::MergeOutcome::Squashed {
                                    ..
                                })
                                | Ok(crate::engine::team::worktree::MergeOutcome::NoChanges) => {
                                    let _ = crate::engine::team::worktree::WorktreeManager::cleanup_worktree(
                                        &cwd,
                                        &wt_buf,
                                        &branch,
                                    )
                                    .await;
                                    agent.worktree_branch = None;
                                }
                                Ok(crate::engine::team::worktree::MergeOutcome::Conflict {
                                    conflicted_files,
                                    details,
                                }) => {
                                    any_failed = true;
                                    let err_msg = format!(
                                        "Merge conflict merging agent '{}' worktree branch into '{}': {:?}. Worktree preserved at '{}' for inspection. Details: {}",
                                        agent.id, target, conflicted_files, wt_path, details
                                    );
                                    agent.fail(err_msg.clone());
                                    if let Some(ref tx) = self.event_tx {
                                        let _ = tx.send(TeamEvent::Error {
                                            team_id: team_id.clone(),
                                            agent_id: Some(agent.id.clone()),
                                            error: err_msg,
                                        });
                                    }
                                }
                                Err(e) => {
                                    any_failed = true;
                                    let err_msg = format!(
                                        "Failed to merge agent '{}' branch '{}': {}",
                                        agent.id, branch, e
                                    );
                                    agent.fail(err_msg.clone());
                                    if let Some(ref tx) = self.event_tx {
                                        let _ = tx.send(TeamEvent::Error {
                                            team_id: team_id.clone(),
                                            agent_id: Some(agent.id.clone()),
                                            error: err_msg,
                                        });
                                    }
                                }
                            }
                        } else {
                            // Agent failed: clean up worktree
                            let _ =
                                crate::engine::team::worktree::WorktreeManager::cleanup_worktree(
                                    &cwd, &wt_buf, &branch,
                                )
                                .await;
                            agent.worktree_branch = None;
                        }
                    }
                }
            }
        }

        let wave_duration_ms = wave_start_time.elapsed().as_millis() as u64;
        if let Some(ref tx) = self.event_tx {
            let _ = tx.send(TeamEvent::WaveCompleted {
                team_id: team.id.clone(),
                wave_index: 0,
                duration_ms: wave_duration_ms,
            });
        }

        // Checkpoint gate after wave 0
        if let Some(ref gate) = self.checkpoint_gate {
            if gate.should_pause() {
                gate.enter_pause();
                if let Some(ref tx) = self.event_tx {
                    let intermediate =
                        serde_json::to_value(&*shared_state.read().await).unwrap_or_default();
                    let _ = tx.send(TeamEvent::WavePaused {
                        team_id: team.id.clone(),
                        wave_index: 0,
                        intermediate_state: intermediate,
                        prompt: Some(
                            "Wave 0 completed. Ready for review or state injection.".into(),
                        ),
                    });
                }
                gate.wait_for_resume().await;
                let injected = gate.drain_injected_state().await;
                if !injected.is_empty() {
                    let mut lock = shared_state.write().await;
                    for (k, v) in injected {
                        lock.set(k, v);
                    }
                }
            }
        }

        // Finalize team
        team.shared_state = shared_state.read().await.clone();
        team.calculate_totals();

        self.close_team(&mut team, any_failed.then_some("One or more agents failed"));

        // Update stored team
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        TeamResult {
            team,
            success: !any_failed,
            error: if any_failed {
                Some("One or more agents failed".to_string())
            } else {
                None
            },
            duration_ms: 0, // Set by caller
        }
    }

    /// Execute agents in sequence.
    ///
    /// Each agent waits for the previous one to complete.
    /// The result of each agent is passed to the next via shared state.
    async fn execute_sequence(
        &self,
        mut team: AgentTeam,
        abort_rx: watch::Receiver<bool>,
        budget: TeamBudgetGuard,
    ) -> TeamResult {
        let shared_state = Arc::new(RwLock::new(team.shared_state.clone()));
        let team_id = team.id.clone();
        let cwd = team
            .cwd
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_cwd.clone());

        // Get team policy
        let team_policy = self.get_team_policy(&team);

        let mut previous_result: Option<String> = None;
        let mut any_failed = false;
        let node_pool = self.build_node_capability_pool().await;
        let is_isolated = team.is_worktree_isolated();
        let project_slug =
            crate::engine::catalog::NamingTemplateEngine::detect_project_slug(&cwd).await;

        for (wave_idx, agent) in team.agents.iter_mut().enumerate() {
            // Check for abort
            if *abort_rx.borrow() {
                agent.skip("Team aborted".to_string());
                any_failed = true;
                continue;
            }

            // Live team-budget enforcement: once the shared spend has met a
            // cap, the remaining sequence agents are denied instead of
            // burning further (issue #162 item 6).
            if let Some(reason) = budget.breach_reason(0) {
                agent.skip(reason.clone());
                if let Some(ref tx) = self.event_tx {
                    let _ = tx.send(TeamEvent::Error {
                        team_id: team.id.clone(),
                        agent_id: Some(agent.id.clone()),
                        error: format!("spawn skipped: {reason}"),
                    });
                }
                any_failed = true;
                continue;
            }

            if let Some(ref tx) = self.event_tx {
                let _ = tx.send(TeamEvent::WaveStarted {
                    team_id: team.id.clone(),
                    wave_index: wave_idx,
                    agent_ids: vec![agent.id.clone()],
                });
            }
            let wave_start_time = std::time::Instant::now();
            Self::capture_deliverable_base_version(&cwd, agent, &self.kit.catalog).await;
            agent.start();

            // Build prompt with context from previous agent
            let prompt = if let Some(ref prev) = previous_result {
                format!(
                    "{}\n\nPrevious agent result:\n{}\n\nContinue from where the previous agent left off.",
                    agent.prompt, prev
                )
            } else {
                agent.prompt.clone()
            };

            // Create agent policy
            let agent_policy = Self::build_agent_policy(&team_policy, Some(agent));

            let role = agent
                .metadata
                .get("role")
                .cloned()
                .or_else(|| Some(agent.name.clone()));
            let team_task = Some(team.task.clone());
            let session_id = agent
                .session_id
                .clone()
                .unwrap_or_else(|| format!("team-{}-{}", team.id, agent.id));

            let remote_target = match self.evaluate_agent_locality(agent, &node_pool) {
                Ok(target) => target,
                Err(e) => {
                    let err_msg = e.message.clone();
                    agent.fail(err_msg.clone());
                    self.close_team(&mut team, Some(&err_msg));
                    return TeamResult {
                        team,
                        success: false,
                        error: Some(err_msg),
                        duration_ms: 0,
                    };
                }
            };

            annotate_locality(agent, remote_target.as_ref());

            let (remote_dispatcher, mesh_peers, mesh_server) = self.remote_dispatch_handles();

            // Execute the agent
            let result = if let Some(peer) = remote_target {
                let res = execute_remote_subagent_task(
                    remote_dispatcher,
                    mesh_peers,
                    mesh_server,
                    RemoteSubagentTask {
                        peer,
                        agent: agent.clone(),
                        prompt,
                        role,
                        team_task,
                        session_id,
                        team_id: team.id.clone(),
                        model: self.default_model.clone(),
                        cwd: cwd.to_string_lossy().to_string(),
                        project_slug: project_slug.clone(),
                        isolate_worktrees: is_isolated,
                        policy: Some(agent_policy.clone()),
                        deliverables: agent.deliverables.clone(),
                        catalog: self.kit.catalog.clone(),
                    },
                    abort_rx.clone(),
                )
                .await;
                // Remote agents have no local pump: their authoritative burn
                // lands here so the next spawn check sees it.
                record_agent_spend(&budget, &res);
                res
            } else {
                Self::execute_single_agent(
                    Arc::clone(&self.api_client),
                    self.tools.resolve_without(SUBAGENT_EXCLUDED_TOOLS),
                    cwd.clone(),
                    self.default_model.clone(),
                    prompt,
                    abort_rx.clone(),
                    Some(agent_policy),
                    agent.id.clone(),
                    self.kit_with_trust_scope(),
                    role,
                    team_task,
                    Some(session_id),
                    Some(team.id.clone()),
                    self.event_tx.clone(),
                    Some(&budget),
                )
                .await
            };

            mark_attestation_outcome(agent, result.is_ok());
            let (success, tokens, duration) = match result {
                Ok(agent_result) => {
                    if agent_result.success {
                        let text = agent_result.text.clone().unwrap_or_default();
                        Self::maybe_persist_agent_artifact(
                            &cwd,
                            agent,
                            &text,
                            &agent_result.files_written,
                            &self.event_tx,
                            &team_id,
                            &self.kit.catalog,
                            self.kit.conflict_policy,
                            &self.kit.memory_store,
                        )
                        .await;
                        let tokens = agent_result.usage.as_ref().map(|u| u.total()).unwrap_or(0);
                        agent.complete(text.clone(), tokens, agent_result.cost_usd);
                        previous_result = Some(text.clone());

                        // Store result in shared state
                        shared_state.write().await.set(
                            format!("agent_{}_result", agent.id),
                            serde_json::json!(text),
                        );
                        (true, tokens, agent_result.duration_ms)
                    } else {
                        let err_text = agent_result.error.clone().unwrap_or_default();
                        Self::maybe_record_agent_failure_incident(
                            agent,
                            &err_text,
                            &self.kit.catalog,
                            &self.kit.memory_store,
                        )
                        .await;
                        agent.fail(err_text);
                        any_failed = true;
                        previous_result = None;
                        (false, 0, agent_result.duration_ms)
                    }
                }
                Err(e) => {
                    let err_text = e.message.clone();
                    Self::maybe_record_agent_failure_incident(
                        agent,
                        &err_text,
                        &self.kit.catalog,
                        &self.kit.memory_store,
                    )
                    .await;
                    mark_budget_exhausted(agent, &e);
                    agent.fail(err_text);
                    any_failed = true;
                    previous_result = None;
                    (false, e.tokens_used, 0)
                }
            };

            if let Some(ref tx) = self.event_tx {
                let _ = tx.send(TeamEvent::AgentCompleted {
                    team_id: team.id.clone(),
                    agent_id: agent.id.clone(),
                    success,
                    tokens,
                    duration_ms: duration,
                });
                let _ = tx.send(TeamEvent::WaveCompleted {
                    team_id: team.id.clone(),
                    wave_index: wave_idx,
                    duration_ms: wave_start_time.elapsed().as_millis() as u64,
                });
            }

            // Checkpoint gate between sequence waves
            if let Some(ref gate) = self.checkpoint_gate {
                if gate.should_pause() {
                    gate.enter_pause();
                    if let Some(ref tx) = self.event_tx {
                        let intermediate =
                            serde_json::to_value(&*shared_state.read().await).unwrap_or_default();
                        let _ = tx.send(TeamEvent::WavePaused {
                            team_id: team.id.clone(),
                            wave_index: wave_idx,
                            intermediate_state: intermediate,
                            prompt: Some(format!(
                                "Wave {} completed. Ready for review or state injection.",
                                wave_idx
                            )),
                        });
                    }
                    gate.wait_for_resume().await;
                    let injected = gate.drain_injected_state().await;
                    if !injected.is_empty() {
                        let mut lock = shared_state.write().await;
                        for (k, v) in injected {
                            lock.set(k, v);
                        }
                    }
                }
            }
        }

        // Finalize team
        team.shared_state = shared_state.read().await.clone();
        team.calculate_totals();

        self.close_team(
            &mut team,
            any_failed.then_some("One or more agents failed in sequence"),
        );

        // Update stored team
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        TeamResult {
            team,
            success: !any_failed,
            error: if any_failed {
                Some("One or more agents failed in sequence".to_string())
            } else {
                None
            },
            duration_ms: 0,
        }
    }

    /// Execute agents according to a DAG using the DagScheduler.
    ///
    /// Agents with no dependencies start first.
    /// As agents complete, their dependents become ready and execute.
    /// The DagScheduler handles topological sorting, dependency resolution,
    /// cycle detection, and parallel execution of ready nodes.
    async fn execute_dag(
        &self,
        mut team: AgentTeam,
        abort_rx: watch::Receiver<bool>,
        budget: TeamBudgetGuard,
    ) -> TeamResult {
        use crate::engine::team::scheduler::{DagScheduler, NodeStatus};

        let shared_state = Arc::new(RwLock::new(team.shared_state.clone()));
        let team_id = team.id.clone();
        let cwd = team
            .cwd
            .clone()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_cwd.clone());

        // Get team policy
        let team_policy = self.get_team_policy(&team);
        let node_pool = self.build_node_capability_pool().await;
        let project_slug =
            crate::engine::catalog::NamingTemplateEngine::detect_project_slug(&cwd).await;

        let is_isolated = team.is_worktree_isolated();
        let target_branch = if is_isolated {
            if !crate::engine::team::worktree::WorktreeManager::is_git_repo(&cwd).await {
                let err_msg = format!(
                    "Cannot use worktree isolation because '{}' is not a git repository. To fix, run 'git init' or disable isolate_worktrees.",
                    cwd.display()
                );
                self.close_team(&mut team, Some(&err_msg));
                return TeamResult {
                    team,
                    success: false,
                    error: Some(err_msg),
                    duration_ms: 0,
                };
            }
            match crate::engine::team::worktree::WorktreeManager::get_current_branch(&cwd).await {
                Ok(b) => Some(b),
                Err(e) => {
                    let err_msg = format!(
                        "Failed to resolve current git branch for worktree isolation: {}",
                        e
                    );
                    self.close_team(&mut team, Some(&err_msg));
                    return TeamResult {
                        team,
                        success: false,
                        error: Some(err_msg),
                        duration_ms: 0,
                    };
                }
            }
        } else {
            None
        };
        let base_ref = team.worktree.as_ref().and_then(|w| w.base_ref.clone());
        let git_author = team.worktree.as_ref().and_then(|w| w.git_author.clone());
        let merge_strategy = team
            .worktree
            .as_ref()
            .map(|w| w.merge_strategy)
            .unwrap_or_default();

        // Create the DAG scheduler from the team
        let mut scheduler = match DagScheduler::from_team(&team) {
            Ok(s) => s,
            Err(e) => {
                let err_msg = format!("Failed to create DAG scheduler: {}", e.message);
                self.close_team(&mut team, Some(&err_msg));
                return TeamResult {
                    team,
                    success: false,
                    error: Some(err_msg),
                    duration_ms: 0,
                };
            }
        };

        // Build and validate the DAG (detects cycles, validates dependencies)
        if let Err(e) = scheduler.build() {
            let err_msg = format!("Invalid DAG structure: {}", e.message);
            self.close_team(&mut team, Some(&err_msg));
            return TeamResult {
                team,
                success: false,
                error: Some(err_msg),
                duration_ms: 0,
            };
        }

        // Get precalculated waves for tracking wave indices and progress
        let _execution_waves = scheduler.execution_waves().unwrap_or_default();
        let mut current_wave_idx = 0;
        let mut wave_start_time = std::time::Instant::now();

        // Track running tasks
        let mut join_set = JoinSet::new();
        let mut any_failed = false;

        // Process until scheduler is complete
        while !scheduler.is_complete() {
            // Check for abort
            if *abort_rx.borrow() {
                // Mark all pending agents as skipped
                for agent in &mut team.agents {
                    if agent.status == SubAgentStatus::Pending {
                        agent.skip("Team aborted".to_string());
                        if scheduler
                            .fail_node(&agent.id, Some("Team aborted"))
                            .is_err()
                        {
                            // Ignore errors during abort
                        }
                    }
                }
                any_failed = true;
                break;
            }

            // Get completed agent IDs
            let completed_ids: HashSet<String> = team
                .agents
                .iter()
                .filter(|a| a.status == SubAgentStatus::Completed)
                .map(|a| a.id.clone())
                .collect();

            // Get running count
            let running_count = team
                .agents
                .iter()
                .filter(|a| a.status == SubAgentStatus::Running)
                .count();

            // Get ready nodes from scheduler (respects max parallelism)
            let ready_nodes = scheduler.get_ready_nodes(
                &completed_ids.iter().map(|s| s.as_str()).collect(),
                running_count,
            );

            // If starting ready agents and join_set is empty, emit wave started
            if join_set.is_empty() && !ready_nodes.is_empty() {
                if let Some(ref tx) = self.event_tx {
                    let _ = tx.send(TeamEvent::WaveStarted {
                        team_id: team.id.clone(),
                        wave_index: current_wave_idx,
                        agent_ids: ready_nodes.clone(),
                    });
                }
                wave_start_time = std::time::Instant::now();
            }

            // Start ready agents
            for agent_id in ready_nodes {
                // Live team-budget enforcement: once the shared spend has met
                // a cap, later-wave spawns are denied instead of burning
                // further (issue #162 item 6).
                if let Some(reason) = budget.breach_reason(0) {
                    let _ = scheduler.fail_node(&agent_id, Some(&reason));
                    let _ = scheduler.skip_dependents(&agent_id, &reason);
                    if let Some(agent) = team.get_agent_mut(&agent_id) {
                        agent.skip(reason.clone());
                    }
                    // Mirror scheduler skips onto still-pending team agents so
                    // the team result reflects every denied agent (same sync
                    // as the dependency-failed join arm).
                    for team_agent in &mut team.agents {
                        if team_agent.status == SubAgentStatus::Pending {
                            if let Some(node) = scheduler.get_node(&team_agent.id) {
                                if node.status == NodeStatus::Skipped {
                                    team_agent.skip(reason.clone());
                                }
                            }
                        }
                    }
                    if let Some(ref tx) = self.event_tx {
                        let _ = tx.send(TeamEvent::Error {
                            team_id: team_id.clone(),
                            agent_id: Some(agent_id.clone()),
                            error: format!("spawn skipped: {reason}"),
                        });
                    }
                    any_failed = true;
                    continue;
                }
                // Get agent prompt and augment with upstream results if this node has dependencies
                let mut prompt = team
                    .get_agent(&agent_id)
                    .map(|a| a.prompt.clone())
                    .unwrap_or_default();

                let deps = scheduler.get_dependencies(&agent_id);
                if !deps.is_empty() {
                    let mut upstream_context = String::from("\n\n# Upstream Agent Results\n");
                    for dep_id in &deps {
                        let dep_agent = team.get_agent(dep_id);
                        let dep_role = dep_agent
                            .and_then(|a| {
                                a.metadata
                                    .get("role")
                                    .cloned()
                                    .or_else(|| Some(a.name.clone()))
                            })
                            .unwrap_or_else(|| dep_id.to_string());
                        let dep_result = dep_agent
                            .and_then(|a| a.result.as_deref())
                            .unwrap_or("(No output provided)");
                        upstream_context.push_str(&format!(
                            "\n## [{}] ({})\n{}\n",
                            dep_id,
                            dep_role,
                            dep_result.trim()
                        ));
                    }
                    prompt.push_str(&upstream_context);
                }

                let agent_ref = team.get_agent(&agent_id).cloned();
                let remote_target = if let Some(ref a) = agent_ref {
                    match self.evaluate_agent_locality(a, &node_pool) {
                        // Worktree-isolated teams may dispatch remotely: the
                        // executing node materializes the ephemeral worktree
                        // (remote worktree contract, Stream 0x05 subagent_task).
                        Ok(target) => target,
                        Err(e) => {
                            let err_msg = e.message.clone();
                            let _ = scheduler.fail_node(&agent_id, Some(&err_msg));
                            let _ = scheduler.skip_dependents(
                                &agent_id,
                                "Affinity or capability resolution failed",
                            );
                            if let Some(agent) = team.get_agent_mut(&agent_id) {
                                agent.fail(err_msg);
                            }
                            any_failed = true;
                            continue;
                        }
                    }
                } else {
                    None
                };

                if let Some(agent) = team.get_agent_mut(&agent_id) {
                    annotate_locality(agent, remote_target.as_ref());
                }
                let is_remote = remote_target.is_some();

                let agent_cwd = if is_isolated && !is_remote {
                    match crate::engine::team::worktree::WorktreeManager::create_worktree(
                        &cwd,
                        &team_id,
                        &agent_id,
                        base_ref.as_deref(),
                    )
                    .await
                    {
                        Ok(wt) => {
                            if let Some(agent) = team.get_agent_mut(&agent_id) {
                                agent.worktree_path = Some(wt.path.to_string_lossy().to_string());
                                agent.worktree_branch = Some(wt.branch_name.clone());
                            }
                            if let Some(node) = scheduler.get_node_mut(&agent_id) {
                                node.worktree_path = Some(wt.path.to_string_lossy().to_string());
                                node.worktree_branch = Some(wt.branch_name.clone());
                            }
                            wt.path
                        }
                        Err(e) => {
                            let err_msg =
                                format!("Failed to create worktree for agent {}: {}", agent_id, e);
                            let _ = scheduler.fail_node(&agent_id, Some(&err_msg));
                            let _ =
                                scheduler.skip_dependents(&agent_id, "Worktree creation failed");
                            if let Some(agent) = team.get_agent_mut(&agent_id) {
                                agent.fail(err_msg);
                            }
                            any_failed = true;
                            continue;
                        }
                    }
                } else {
                    cwd.clone()
                };

                // Mark as running in both scheduler and team
                if scheduler.start_node(&agent_id).is_err() {
                    continue;
                }
                if let Some(agent) = team.get_agent_mut(&agent_id) {
                    Self::capture_deliverable_base_version(&agent_cwd, agent, &self.kit.catalog)
                        .await;
                    agent.start();
                }

                let role = team.get_agent(&agent_id).and_then(|a| {
                    a.metadata
                        .get("role")
                        .cloned()
                        .or_else(|| Some(a.name.clone()))
                });
                let session_id = team
                    .get_agent(&agent_id)
                    .and_then(|a| a.session_id.clone())
                    .unwrap_or_else(|| format!("team-{}-{}", team.id, agent_id));
                let team_task = Some(team.task.clone());

                let api_client = Arc::clone(&self.api_client);
                let tools = self.tools.resolve_without(SUBAGENT_EXCLUDED_TOOLS);
                let cwd_clone = agent_cwd;
                let model = self.default_model.clone();
                let shared_state_clone = Arc::clone(&shared_state);
                let agent_policy =
                    Self::build_agent_policy(&team_policy, team.get_agent(&agent_id));
                let agent_id_for_result = agent_id.clone();
                let kit = self.kit_with_trust_scope();
                let agent_abort_rx = abort_rx.clone();
                let team_id_clone = team.id.clone();
                let event_tx_clone = self.event_tx.clone();
                let (remote_dispatcher, mesh_peers, mesh_server) = self.remote_dispatch_handles();
                let sub_agent_for_remote = agent_ref;
                let agent_deliverables = sub_agent_for_remote
                    .as_ref()
                    .map(|a| a.deliverables.clone())
                    .unwrap_or_default();
                let node_project_slug = project_slug.clone();
                let budget_guard = budget.clone();

                join_set.spawn(async move {
                    let result = if let Some(peer) = remote_target {
                        let res = if let Some(sub_agent) = sub_agent_for_remote {
                            execute_remote_subagent_task(
                                remote_dispatcher,
                                mesh_peers,
                                mesh_server,
                                RemoteSubagentTask {
                                    peer,
                                    agent: sub_agent,
                                    prompt,
                                    role,
                                    team_task,
                                    session_id,
                                    team_id: team_id_clone,
                                    model,
                                    cwd: cwd_clone.to_string_lossy().to_string(),
                                    project_slug: node_project_slug,
                                    isolate_worktrees: is_isolated,
                                    policy: Some(agent_policy),
                                    deliverables: agent_deliverables,
                                    catalog: kit.catalog.clone(),
                                },
                                agent_abort_rx,
                            )
                            .await
                        } else {
                            Err(TeamError::with_agent(
                                "missing_agent",
                                &agent_id_for_result,
                                "Agent not found in team",
                            ))
                        };
                        // Remote agents have no local pump: their
                        // authoritative burn lands here so later spawn/turn
                        // checks see it.
                        record_agent_spend(&budget_guard, &res);
                        res
                    } else {
                        Self::execute_single_agent(
                            api_client,
                            tools,
                            cwd_clone,
                            model,
                            prompt,
                            agent_abort_rx,
                            Some(agent_policy),
                            agent_id_for_result.clone(),
                            kit,
                            role,
                            team_task,
                            Some(session_id),
                            Some(team_id_clone),
                            event_tx_clone,
                            Some(&budget_guard),
                        )
                        .await
                    };

                    (agent_id_for_result, result, shared_state_clone)
                });
            }

            // Wait for at least one agent to complete
            if join_set.is_empty() && !scheduler.is_complete() {
                // No running tasks but not complete - this means we have an undetected cycle or stall
                any_failed = true;
                break;
            }

            if !join_set.is_empty() {
                if let Some(result) = join_set.join_next().await {
                    match result {
                        Ok((agent_id, agent_result, state)) => {
                            match agent_result {
                                Ok(result) => {
                                    if let Some(agent) = team.get_agent_mut(&agent_id) {
                                        mark_attestation_outcome(agent, true);
                                    }
                                    if result.success {
                                        // Mark as completed in scheduler
                                        let _ = scheduler.complete_node(&agent_id);

                                        let (tokens, duration) = if let Some(agent) =
                                            team.get_agent_mut(&agent_id)
                                        {
                                            let tok = result
                                                .usage
                                                .as_ref()
                                                .map(|u| u.total())
                                                .unwrap_or(0);
                                            let text = result.text.clone().unwrap_or_default();
                                            let agent_wt_dir =
                                                agent.worktree_path.as_ref().map(PathBuf::from);
                                            let effective_artifact_cwd =
                                                agent_wt_dir.as_deref().unwrap_or(&cwd);
                                            Self::maybe_persist_agent_artifact(
                                                effective_artifact_cwd,
                                                agent,
                                                &text,
                                                &result.files_written,
                                                &self.event_tx,
                                                &team_id,
                                                &self.kit.catalog,
                                                self.kit.conflict_policy,
                                                &self.kit.memory_store,
                                            )
                                            .await;
                                            if let Some(ref wt_dir) = agent_wt_dir {
                                                let commit_msg = format!(
                                                    "feat(team): task {} completed",
                                                    agent_id
                                                );
                                                let _ = crate::engine::team::worktree::WorktreeManager::commit_task(
                                                        wt_dir,
                                                        &commit_msg,
                                                        git_author.as_ref(),
                                                    )
                                                    .await;
                                            }
                                            agent.complete(text, tok, result.cost_usd);
                                            (tok, result.duration_ms)
                                        } else {
                                            (0, 0)
                                        };

                                        // Store result in shared state
                                        if let Some(text) = &result.text {
                                            state.write().await.set(
                                                format!("agent_{}_result", agent_id),
                                                serde_json::json!(text),
                                            );
                                        }

                                        if let Some(ref tx) = self.event_tx {
                                            let _ = tx.send(TeamEvent::AgentCompleted {
                                                team_id: team.id.clone(),
                                                agent_id: agent_id.clone(),
                                                success: true,
                                                tokens,
                                                duration_ms: duration,
                                            });
                                        }
                                    } else {
                                        // Mark as failed in scheduler
                                        let _ =
                                            scheduler.fail_node(&agent_id, result.error.as_deref());

                                        // Skip all dependents
                                        let _ = scheduler
                                            .skip_dependents(&agent_id, "Dependency failed");

                                        // Update agent status
                                        if let Some(agent) = team.get_agent_mut(&agent_id) {
                                            let err_text = result.error.clone().unwrap_or_default();
                                            Self::maybe_record_agent_failure_incident(
                                                agent,
                                                &err_text,
                                                &self.kit.catalog,
                                                &self.kit.memory_store,
                                            )
                                            .await;
                                            agent.fail(err_text);
                                        }

                                        if let Some(ref tx) = self.event_tx {
                                            let _ = tx.send(TeamEvent::AgentCompleted {
                                                team_id: team.id.clone(),
                                                agent_id: agent_id.clone(),
                                                success: false,
                                                tokens: 0,
                                                duration_ms: result.duration_ms,
                                            });
                                        }

                                        // Update skipped agents in team
                                        for team_agent in &mut team.agents {
                                            if let Some(node) = scheduler.get_node(&team_agent.id) {
                                                if node.status == NodeStatus::Skipped {
                                                    team_agent
                                                        .skip("Dependency failed".to_string());
                                                }
                                            }
                                        }

                                        any_failed = true;
                                    }
                                }
                                Err(e) => {
                                    // Mark as failed in scheduler
                                    let _ = scheduler.fail_node(&agent_id, Some(&e.message));

                                    // Skip all dependents
                                    let _ =
                                        scheduler.skip_dependents(&agent_id, "Dependency failed");

                                    // Update agent status
                                    if let Some(agent) = team.get_agent_mut(&agent_id) {
                                        mark_attestation_outcome(agent, false);
                                        let err_text = e.message.clone();
                                        Self::maybe_record_agent_failure_incident(
                                            agent,
                                            &err_text,
                                            &self.kit.catalog,
                                            &self.kit.memory_store,
                                        )
                                        .await;
                                        mark_budget_exhausted(agent, &e);
                                        agent.fail(err_text);
                                    }

                                    if let Some(ref tx) = self.event_tx {
                                        let _ = tx.send(TeamEvent::AgentCompleted {
                                            team_id: team.id.clone(),
                                            agent_id: agent_id.clone(),
                                            success: false,
                                            tokens: e.tokens_used,
                                            duration_ms: 0,
                                        });
                                    }

                                    // Update skipped agents in team
                                    for team_agent in &mut team.agents {
                                        if let Some(node) = scheduler.get_node(&team_agent.id) {
                                            if node.status == NodeStatus::Skipped {
                                                team_agent.skip("Dependency failed".to_string());
                                            }
                                        }
                                    }

                                    any_failed = true;
                                }
                            }
                        }
                        Err(_e) => {
                            any_failed = true;
                        }
                    }
                }

                // If join_set just drained all running tasks for this wave
                if join_set.is_empty() {
                    // Merge any completed worktree branches for this wave
                    if let Some(ref target) = target_branch {
                        let auto_merge =
                            team.worktree.as_ref().map(|w| w.auto_merge).unwrap_or(true);
                        if auto_merge {
                            for agent in &mut team.agents {
                                if let (Some(branch), Some(wt_path)) =
                                    (agent.worktree_branch.clone(), agent.worktree_path.clone())
                                {
                                    let wt_buf = PathBuf::from(&wt_path);
                                    if agent.status == SubAgentStatus::Completed {
                                        match crate::engine::team::worktree::WorktreeManager::merge_task_branch(
                                            &cwd,
                                            target,
                                            &branch,
                                            merge_strategy,
                                            git_author.as_ref(),
                                        )
                                        .await
                                        {
                                            Ok(crate::engine::team::worktree::MergeOutcome::FastForward { .. })
                                            | Ok(crate::engine::team::worktree::MergeOutcome::ThreeWaySuccess { .. })
                                            | Ok(crate::engine::team::worktree::MergeOutcome::Squashed { .. })
                                            | Ok(crate::engine::team::worktree::MergeOutcome::NoChanges) => {
                                                let _ = crate::engine::team::worktree::WorktreeManager::cleanup_worktree(
                                                    &cwd,
                                                    &wt_buf,
                                                    &branch,
                                                )
                                                .await;
                                                agent.worktree_branch = None;
                                            }
                                            Ok(crate::engine::team::worktree::MergeOutcome::Conflict {
                                                conflicted_files,
                                                details,
                                            }) => {
                                                any_failed = true;
                                                let err_msg = format!(
                                                    "Merge conflict merging agent '{}' worktree branch into '{}': {:?}. Worktree preserved at '{}' for inspection. Details: {}",
                                                    agent.id, target, conflicted_files, wt_path, details
                                                );
                                                let _ = scheduler.fail_node(&agent.id, Some("Merge conflict"));
                                                let _ = scheduler.skip_dependents(&agent.id, "Merge conflict");
                                                agent.fail(err_msg.clone());
                                                if let Some(ref tx) = self.event_tx {
                                                    let _ = tx.send(TeamEvent::Error {
                                                        team_id: team_id.clone(),
                                                        agent_id: Some(agent.id.clone()),
                                                        error: err_msg,
                                                    });
                                                }
                                            }
                                            Err(e) => {
                                                any_failed = true;
                                                let err_msg = format!(
                                                    "Failed to merge agent '{}' branch '{}': {}",
                                                    agent.id, branch, e
                                                );
                                                let _ = scheduler.fail_node(&agent.id, Some(&err_msg));
                                                let _ = scheduler.skip_dependents(&agent.id, "Branch merge failed");
                                                agent.fail(err_msg.clone());
                                                if let Some(ref tx) = self.event_tx {
                                                    let _ = tx.send(TeamEvent::Error {
                                                        team_id: team_id.clone(),
                                                        agent_id: Some(agent.id.clone()),
                                                        error: err_msg,
                                                    });
                                                }
                                            }
                                        }
                                    } else {
                                        // Clean up failed/skipped agent worktree
                                        let _ = crate::engine::team::worktree::WorktreeManager::cleanup_worktree(
                                            &cwd,
                                            &wt_buf,
                                            &branch,
                                        )
                                        .await;
                                        agent.worktree_branch = None;
                                    }
                                }
                            }
                        }
                    }

                    let wave_dur = wave_start_time.elapsed().as_millis() as u64;
                    if let Some(ref tx) = self.event_tx {
                        let _ = tx.send(TeamEvent::WaveCompleted {
                            team_id: team.id.clone(),
                            wave_index: current_wave_idx,
                            duration_ms: wave_dur,
                        });
                    }

                    // Checkpoint pause
                    if let Some(ref gate) = self.checkpoint_gate {
                        if gate.should_pause() && !scheduler.is_complete() {
                            gate.enter_pause();
                            if let Some(ref tx) = self.event_tx {
                                let intermediate =
                                    serde_json::to_value(&*shared_state.read().await)
                                        .unwrap_or_default();
                                let _ = tx.send(TeamEvent::WavePaused {
                                    team_id: team.id.clone(),
                                    wave_index: current_wave_idx,
                                    intermediate_state: intermediate,
                                    prompt: Some(format!("DAG Wave {} completed. Ready for review or state injection.", current_wave_idx)),
                                });
                            }
                            gate.wait_for_resume().await;
                            let injected = gate.drain_injected_state().await;
                            if !injected.is_empty() {
                                let mut lock = shared_state.write().await;
                                for (k, v) in injected {
                                    lock.set(k, v);
                                }
                            }
                        }
                    }
                    current_wave_idx += 1;
                }
            }
        }

        // Clean up any remaining worktrees on exit
        if is_isolated {
            for agent in &team.agents {
                if let (Some(ref branch), Some(ref wt_path)) =
                    (&agent.worktree_branch, &agent.worktree_path)
                {
                    let _ = crate::engine::team::worktree::WorktreeManager::cleanup_worktree(
                        &cwd,
                        Path::new(wt_path),
                        branch,
                    )
                    .await;
                }
            }
        }

        // Finalize team
        team.shared_state = shared_state.read().await.clone();
        team.calculate_totals();

        let err_msg = if any_failed {
            let failed_agents: Vec<String> = team
                .agents
                .iter()
                .filter(|a| a.status == SubAgentStatus::Failed)
                .map(|a| {
                    if let Some(ref err) = a.error {
                        format!("{}: {}", a.id, err)
                    } else {
                        a.id.clone()
                    }
                })
                .collect();
            if failed_agents.is_empty() {
                "One or more agents failed in DAG execution".to_string()
            } else {
                format!(
                    "Agent(s) failed in DAG execution: {}",
                    failed_agents.join("; ")
                )
            }
        } else {
            String::new()
        };

        self.close_team(&mut team, any_failed.then_some(err_msg.as_str()));

        // Update stored team
        self.teams
            .write()
            .await
            .insert(team.id.clone(), team.clone());

        TeamResult {
            team,
            success: !any_failed,
            error: if any_failed { Some(err_msg) } else { None },
            duration_ms: 0,
        }
    }

    /// Extract artifact content from the agent's textual response.
    /// If target_file has a specific extension (.html, .md, .json, etc.) and the text contains
    /// a matching fenced code block, extracts the code. If HTML tags are present, extracts
    /// the full HTML document. Otherwise returns the trimmed text.
    pub fn extract_artifact_content(text: &str, target_file: &Path) -> String {
        let ext = target_file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        let trimmed = text.trim();
        if trimmed.is_empty() {
            return String::new();
        }

        // 1. Try language-specific fenced block with alias matching
        if !ext.is_empty() {
            let candidate_tags: &[&str] = match ext.as_str() {
                "md" | "markdown" => &["markdown", "md"],
                "html" | "htm" => &["html", "htm"],
                "js" | "javascript" => &["javascript", "js"],
                "ts" | "typescript" => &["typescript", "ts"],
                "py" | "python" => &["python", "py"],
                "rs" | "rust" => &["rust", "rs"],
                "sh" | "bash" => &["bash", "sh", "shell"],
                "yml" | "yaml" => &["yaml", "yml"],
                "json" | "jsonl" => &["json", "jsonl"],
                _ => &[ext.as_str()],
            };

            if let Some(content) = Self::extract_fenced_block(trimmed, candidate_tags) {
                return content;
            }
        }

        // 2. Special case for HTML: <!DOCTYPE html> ... </html> or <html> ... </html>
        if ext == "html" || ext == "htm" {
            let lower = trimmed.to_lowercase();
            let start_pos = lower.find("<!doctype html").or_else(|| lower.find("<html"));
            let end_pos = lower.rfind("</html>").map(|p| p + "</html>".len());
            if let (Some(s), Some(e)) = (start_pos, end_pos) {
                if e > s {
                    return trimmed[s..e].trim().to_string();
                }
            }
        }

        // 3. Fallback: if entire text is wrapped in generic ```...```, unwrap it
        if trimmed.starts_with("```") && trimmed.ends_with("```") && trimmed.len() >= 6 {
            let inner = &trimmed[3..trimmed.len() - 3];
            let after_first_line = inner
                .split_once('\n')
                .map(|(_, rest)| rest)
                .unwrap_or(inner);
            return after_first_line.trim().to_string();
        }

        trimmed.to_string()
    }

    /// Helper to extract content from a fenced code block matching candidate language tags.
    /// Handles nested code blocks within markdown cleanly by tracking fence depth.
    fn extract_fenced_block(text: &str, candidate_tags: &[&str]) -> Option<String> {
        let mut in_block = false;
        let mut min_backticks = 3;
        let mut inner_depth = 0usize;
        let mut collected = Vec::new();

        for line in text.lines() {
            let trimmed_line = line.trim();
            if !in_block {
                let backtick_count = trimmed_line.chars().take_while(|&c| c == '`').count();
                if backtick_count >= 3 {
                    let info_str = trimmed_line[backtick_count..].trim();
                    let first_word = info_str
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    if candidate_tags
                        .iter()
                        .any(|&tag| tag.eq_ignore_ascii_case(&first_word))
                    {
                        in_block = true;
                        min_backticks = backtick_count;
                        inner_depth = 0;
                        collected.clear();
                    }
                }
            } else {
                let backtick_count = trimmed_line.chars().take_while(|&c| c == '`').count();
                if backtick_count >= 3 {
                    let rest = trimmed_line[backtick_count..].trim();
                    if rest.is_empty() {
                        // Potential closing fence
                        if backtick_count >= min_backticks && inner_depth == 0 {
                            return Some(collected.join("\n").trim().to_string());
                        } else if inner_depth > 0 {
                            inner_depth -= 1;
                            collected.push(line);
                        } else {
                            collected.push(line);
                        }
                    } else {
                        // Opening of nested code block (e.g. ```bash inside ```markdown)
                        inner_depth += 1;
                        collected.push(line);
                    }
                } else {
                    collected.push(line);
                }
            }
        }

        if in_block && !collected.is_empty() {
            Some(collected.join("\n").trim().to_string())
        } else {
            None
        }
    }

    /// Capture the initial base_version of an agent's deliverable from the catalog event log.
    pub async fn capture_deliverable_base_version(
        cwd: &Path,
        agent: &mut SubAgent,
        catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
    ) {
        let output_rel = agent
            .output_file
            .clone()
            .or_else(|| agent.metadata.get("output_file").cloned())
            .or_else(|| agent.metadata.get("artifact_path").cloned());

        let output_rel = match output_rel {
            Some(p) if !p.trim().is_empty() => p.trim().to_string(),
            _ => return,
        };

        if let Some(cat_store) = catalog {
            // A dispatch-stamped catalog slug is authoritative: it carries
            // the registry identity cross-project URN lookups resolve
            // against, which cwd-based detection can diverge from (git
            // toplevel basename vs. registered subdirectory).
            let project_slug = match cat_store.project_slug().await {
                Some(stamped) => stamped,
                None => {
                    crate::engine::catalog::NamingTemplateEngine::detect_project_slug(cwd).await
                }
            };
            let (git_branch, git_commit, git_dirty) =
                crate::engine::catalog::NamingTemplateEngine::detect_git_context(cwd).await;

            let naming_engine = crate::engine::catalog::NamingTemplateEngine::new();
            let ext = Path::new(&output_rel)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_string();

            let ctx = crate::engine::catalog::naming::TemplateContext {
                project: project_slug.clone(),
                branch: git_branch,
                commit: git_commit,
                git_dirty,
                agent: agent.id.clone(),
                team_id: None,
                ext,
                original_stem: None,
            };

            let (_, pointer_rel) = naming_engine.resolve_artifact_paths(&output_rel, &ctx);
            let stream_id = crate::engine::catalog::deliverable::deliverable_stream_id(
                &project_slug,
                &pointer_rel,
            );

            if let Ok(ver_opt) = cat_store.event_log().stream_version_async(stream_id).await {
                let ver_str = ver_opt
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "0".to_string());
                agent.metadata.insert("base_version".to_string(), ver_str);
            }
        }
    }

    /// Check if an agent failed against stale dependencies and record an episodic incident.
    pub async fn maybe_record_agent_failure_incident(
        agent: &SubAgent,
        error_msg: &str,
        catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
        memory_store: &Option<Arc<crate::engine::memory::MemoryStore>>,
    ) {
        let mem_store = match memory_store {
            Some(m) => m,
            None => return,
        };

        let cat_store = match catalog {
            Some(c) => c,
            None => return,
        };

        let all_entries = cat_store.list_all().await;
        let mut stale_urns = Vec::new();
        for e in all_entries {
            let is_dirty = e
                .metadata
                .get("is_dirty")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_dirty {
                stale_urns.push(e.urn);
            } else if let Some(v) = cat_store.projection().get_cached_verdict(&e.urn).await {
                if matches!(v.kind, crate::engine::catalog::projection::VerdictKind::Red) {
                    stale_urns.push(e.urn);
                }
            }
        }
        stale_urns.dedup();

        if !stale_urns.is_empty() {
            let synth = cat_store.incident_synthesizer();
            let role_name = agent
                .metadata
                .get("role")
                .cloned()
                .unwrap_or_else(|| agent.name.clone());
            if let Some(incident) =
                synth.synthesize_task_failure(&agent.id, &role_name, &stale_urns, error_msg)
            {
                let _ = mem_store.upsert_incident(&incident).await;
            }
        }
    }

    /// Automatically persist an agent's deliverable to disk if output_file (or metadata) is specified.
    #[allow(clippy::too_many_arguments)]
    pub async fn maybe_persist_agent_artifact(
        cwd: &Path,
        agent: &mut SubAgent,
        text: &str,
        agent_written_files: &[String],
        event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
        team_id: &str,
        catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
        default_conflict_policy: crate::engine::catalog::ConflictPolicy,
        memory_store: &Option<Arc<crate::engine::memory::MemoryStore>>,
    ) {
        let output_rel = agent
            .output_file
            .clone()
            .or_else(|| agent.metadata.get("output_file").cloned())
            .or_else(|| agent.metadata.get("artifact_path").cloned());

        let output_rel = match output_rel {
            Some(p) if !p.trim().is_empty() => p.trim().to_string(),
            _ => return,
        };

        // Detect project slug and git context. A dispatch-stamped catalog
        // slug is authoritative: it carries the registry identity that
        // cross-project URN lookups resolve against.
        let project_slug = match catalog {
            Some(cat_store) => match cat_store.project_slug().await {
                Some(stamped) => stamped,
                None => {
                    crate::engine::catalog::NamingTemplateEngine::detect_project_slug(cwd).await
                }
            },
            None => crate::engine::catalog::NamingTemplateEngine::detect_project_slug(cwd).await,
        };
        let (git_branch, git_commit, git_dirty) =
            crate::engine::catalog::NamingTemplateEngine::detect_git_context(cwd).await;

        let naming_engine = crate::engine::catalog::NamingTemplateEngine::new();
        let ext = Path::new(&output_rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();

        let ctx = crate::engine::catalog::naming::TemplateContext {
            project: project_slug.clone(),
            branch: git_branch.clone(),
            commit: git_commit.clone(),
            git_dirty,
            agent: agent.id.clone(),
            team_id: Some(team_id.to_string()),
            ext,
            original_stem: None,
        };

        let (versioned_rel, pointer_rel) = naming_engine.resolve_artifact_paths(&output_rel, &ctx);

        // Security check: validate paths and ensure they stay strictly within cwd
        let normalized_versioned =
            match crate::tools::builtins::path_utils::resolve_and_validate_path(
                &versioned_rel.to_string_lossy(),
                cwd,
                &[],
            ) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!(
                        "[team] Security: rejected invalid or out-of-cwd artifact target '{:?}' for agent '{}': {}",
                        versioned_rel, agent.id, e
                    );
                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::Error {
                            team_id: team_id.to_string(),
                            agent_id: Some(agent.id.clone()),
                            error: format!("Security rejected invalid artifact target: {}", e),
                        });
                    }
                    return;
                }
            };

        let normalized_pointer = match crate::tools::builtins::path_utils::resolve_and_validate_path(
            &pointer_rel.to_string_lossy(),
            cwd,
            &[],
        ) {
            Ok(p) => p,
            Err(e) => {
                eprintln!(
                    "[team] Security: rejected invalid pointer target '{:?}' for agent '{}': {}",
                    pointer_rel, agent.id, e
                );
                if let Some(ref tx) = event_tx {
                    let _ = tx.send(TeamEvent::Error {
                        team_id: team_id.to_string(),
                        agent_id: Some(agent.id.clone()),
                        error: format!("Security rejected invalid pointer target: {}", e),
                    });
                }
                return;
            }
        };

        let content = Self::extract_artifact_content(text, &normalized_versioned);
        if content.is_empty() {
            return;
        }

        // No-clobber guard (issue #82): when the agent authored the declared
        // output or its versioned target itself during its session
        // (FileWrite/FileEdit), the harvest must never overwrite that
        // deliverable with the final message. Equal content is the
        // idempotent re-run case and proceeds.
        let authored_target = [normalized_pointer.as_path(), normalized_versioned.as_path()]
            .into_iter()
            .find(|target| {
                agent_written_files.iter().any(|written| {
                    let written_path = Path::new(written);
                    let absolute = if written_path.is_absolute() {
                        written_path.to_path_buf()
                    } else {
                        cwd.join(written_path)
                    };
                    crate::tools::builtins::path_utils::normalize_path(&absolute).as_path()
                        == *target
                })
            });
        if let Some(target) = authored_target {
            if let Ok(existing) = tokio::fs::read_to_string(target).await {
                if existing != content {
                    eprintln!(
                        "[team] No-clobber: deliverable already authored by agent '{}' at {}; \
                         final message not persisted there",
                        agent.id,
                        target.display()
                    );
                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::ArtifactConflict {
                            team_id: team_id.to_string(),
                            agent_id: agent.id.clone(),
                            stream_id: target.display().to_string(),
                            expected_version: None,
                            actual_version: None,
                            path: target.display().to_string(),
                            policy: "no_clobber_agent_authored".to_string(),
                        });
                    }
                    return;
                }
            }
        }

        let base_version: Option<i64> = agent
            .metadata
            .get("base_version")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|v| *v > 0);

        let conflict_policy = agent
            .metadata
            .get("conflict_policy")
            .and_then(|s| s.parse::<crate::engine::catalog::ConflictPolicy>().ok())
            .unwrap_or(default_conflict_policy);

        let path_display = normalized_pointer.display().to_string();
        let versioned_display = normalized_versioned.display().to_string();
        let bytes_len = content.len();

        let resource_id = format!(
            "{}-{}",
            agent.id,
            normalized_versioned
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("artifact")
        );
        let urn = crate::engine::catalog::IndexEntry::build_urn(
            crate::engine::catalog::IndexCategory::Artifact,
            &project_slug,
            &resource_id,
        );

        let vrel = normalized_versioned
            .strip_prefix(cwd)
            .unwrap_or(&normalized_versioned)
            .to_path_buf();
        let prel = normalized_pointer
            .strip_prefix(cwd)
            .unwrap_or(&normalized_pointer)
            .to_path_buf();

        async fn extract_and_upsert_decisions_if_any(
            mem_store_opt: &Option<Arc<crate::engine::memory::MemoryStore>>,
            content_str: &str,
            urn_str: &str,
            versioned_p: &Path,
        ) {
            if let Some(ref mem_store) = mem_store_opt {
                if crate::engine::memory::DecisionExtractor::is_architectural_path(versioned_p)
                    || crate::engine::memory::DecisionExtractor::is_architectural_content(
                        content_str,
                    )
                {
                    crate::engine::memory::process_and_upsert_deliverable_decisions(
                        content_str,
                        urn_str,
                        Some(versioned_p),
                        mem_store,
                    )
                    .await;
                }
            }
        }

        if let Some(cat_store) = catalog {
            let record_res = crate::engine::catalog::record_deliverable_async(
                cwd.to_path_buf(),
                project_slug.clone(),
                prel.clone(),
                vrel.clone(),
                content.as_bytes().to_vec(),
                base_version,
                conflict_policy,
                cat_store.event_log().clone(),
                Some(urn.clone()),
                Some(team_id.to_string()),
                Some(agent.id.clone()),
            )
            .await;

            match record_res {
                Ok(crate::engine::catalog::DeliverableOutcome::Recorded {
                    version,
                    versioned_path,
                    pointer_path,
                    content_hash,
                }) => {
                    agent.metadata.insert(
                        "saved_artifact".to_string(),
                        pointer_path.display().to_string(),
                    );
                    agent.metadata.insert(
                        "versioned_artifact".to_string(),
                        versioned_path.display().to_string(),
                    );
                    agent
                        .metadata
                        .insert("artifact_urn".to_string(), urn.clone());
                    agent
                        .metadata
                        .insert("deliverable_version".to_string(), version.to_string());

                    let entry = crate::engine::catalog::IndexEntry {
                        urn: urn.clone(),
                        category: crate::engine::catalog::IndexCategory::Artifact,
                        name: format!("{} artifact", agent.id),
                        relative_path: vrel,
                        content_hash: content_hash.clone(),
                        size_bytes: bytes_len as u64,
                        created_at: chrono::Utc::now(),
                        updated_at: chrono::Utc::now(),
                        provenance: crate::engine::catalog::Provenance {
                            project_slug,
                            git_commit,
                            git_branch,
                            git_dirty,
                            team_id: Some(team_id.to_string()),
                            agent_id: Some(agent.id.clone()),
                            generator_model: agent.metadata.get("model").cloned(),
                            run_id: None,
                        },
                        metadata: serde_json::json!({
                            "pointer_path": prel.to_string_lossy(),
                            "dependencies": agent.dependencies.clone(),
                            "version": version,
                            "content_sha256": content_hash,
                        }),
                    };

                    if let Err(e) = cat_store.insert(entry).await {
                        eprintln!("[team] Failed to register artifact in catalog: {}", e);
                    }

                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::ArtifactSaved {
                            team_id: team_id.to_string(),
                            agent_id: agent.id.clone(),
                            path: path_display,
                            bytes: bytes_len,
                        });
                    }

                    extract_and_upsert_decisions_if_any(
                        memory_store,
                        &content,
                        &urn,
                        &normalized_versioned,
                    )
                    .await;
                }
                Ok(crate::engine::catalog::DeliverableOutcome::Unchanged {
                    version,
                    versioned_path,
                    pointer_path,
                    ..
                }) => {
                    agent.metadata.insert(
                        "saved_artifact".to_string(),
                        pointer_path.display().to_string(),
                    );
                    agent.metadata.insert(
                        "versioned_artifact".to_string(),
                        versioned_path.display().to_string(),
                    );
                    agent
                        .metadata
                        .insert("artifact_urn".to_string(), urn.clone());
                    agent
                        .metadata
                        .insert("deliverable_version".to_string(), version.to_string());

                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::ArtifactSaved {
                            team_id: team_id.to_string(),
                            agent_id: agent.id.clone(),
                            path: path_display,
                            bytes: bytes_len,
                        });
                    }

                    extract_and_upsert_decisions_if_any(
                        memory_store,
                        &content,
                        &urn,
                        &normalized_versioned,
                    )
                    .await;
                }
                Ok(crate::engine::catalog::DeliverableOutcome::Conflict {
                    expected_version,
                    actual_version,
                    kept_as,
                }) => {
                    let stream_id = crate::engine::catalog::deliverable::deliverable_stream_id(
                        &project_slug,
                        &prel,
                    );
                    let kept_path_display = kept_as
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    if let Some(ref kept) = kept_as {
                        agent.metadata.insert(
                            "conflicted_artifact".to_string(),
                            kept.display().to_string(),
                        );
                    }

                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::ArtifactConflict {
                            team_id: team_id.to_string(),
                            agent_id: agent.id.clone(),
                            stream_id,
                            expected_version,
                            actual_version,
                            path: kept_path_display,
                            policy: conflict_policy.to_string(),
                        });
                    }
                }
                Err(e) => {
                    eprintln!(
                        "[team] Failed to persist artifact to '{:?}': {}",
                        normalized_versioned, e
                    );
                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::Error {
                            team_id: team_id.to_string(),
                            agent_id: Some(agent.id.clone()),
                            error: format!("Failed to persist artifact: {}", e),
                        });
                    }
                }
            }
        } else {
            // Fallback when catalog is not available: atomic write + atomic pointer swap
            let write_res = crate::fs_atomic::write_atomic_async(
                normalized_versioned.clone(),
                content.as_bytes().to_vec(),
            )
            .await;
            match write_res {
                Ok(_) => {
                    if normalized_versioned != normalized_pointer {
                        if let Err(e) = crate::fs_atomic::replace_symlink_atomic_async(
                            normalized_versioned.clone(),
                            normalized_pointer.clone(),
                        )
                        .await
                        {
                            eprintln!(
                                "[team] Failed to update artifact pointer '{:?}': {}",
                                normalized_pointer, e
                            );
                        }
                    }
                    agent
                        .metadata
                        .insert("saved_artifact".to_string(), path_display.clone());
                    agent
                        .metadata
                        .insert("versioned_artifact".to_string(), versioned_display);
                    agent
                        .metadata
                        .insert("artifact_urn".to_string(), urn.clone());

                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::ArtifactSaved {
                            team_id: team_id.to_string(),
                            agent_id: agent.id.clone(),
                            path: path_display,
                            bytes: bytes_len,
                        });
                    }

                    extract_and_upsert_decisions_if_any(
                        memory_store,
                        &content,
                        &urn,
                        &normalized_versioned,
                    )
                    .await;
                }
                Err(e) => {
                    eprintln!(
                        "[team] Failed to write artifact to '{:?}': {}",
                        normalized_versioned, e
                    );
                    if let Some(ref tx) = event_tx {
                        let _ = tx.send(TeamEvent::Error {
                            team_id: team_id.to_string(),
                            agent_id: Some(agent.id.clone()),
                            error: format!("Failed to write artifact: {}", e),
                        });
                    }
                }
            }
        }
    }

    /// Execute a single sub-agent.
    ///
    /// Creates a QueryEngine and runs the prompt, returning the result.
    /// Applies policy restrictions on tools, budget, and turns. Also the
    /// execution backend for inbound remote `subagent_task` dispatches
    /// (registered into the MeshWorker at daemon startup).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_single_agent(
        api_client: Arc<UnifiedClient>,
        tools: Vec<Arc<dyn Tool>>,
        cwd: PathBuf,
        model: String,
        prompt: String,
        abort_rx: watch::Receiver<bool>,
        agent_policy: Option<crate::engine::team::policy::AgentPolicy>,
        agent_id: String,
        kit: crate::engine::kit::HeadlessEngineKit,
        role: Option<String>,
        team_task: Option<String>,
        session_id: Option<String>,
        team_id: Option<String>,
        event_tx: Option<broadcast::Sender<TeamEvent>>,
        budget: Option<&TeamBudgetGuard>,
    ) -> Result<crate::engine::team::policy::AgentResult, TeamError> {
        use crate::engine::team::policy::{AgentResult, AgentUsage};

        let start_time = std::time::Instant::now();

        // Get policy constraints or use defaults
        let max_turns = agent_policy
            .as_ref()
            .map(|p| p.max_turns)
            .unwrap_or_else(crate::engine::team::policy::default_max_turns);
        let max_budget = agent_policy.as_ref().and_then(|p| p.max_cost_usd);
        let max_tokens_budget = agent_policy.as_ref().and_then(|p| p.max_tokens);
        let agent_timeout_secs = agent_policy.as_ref().map(|p| p.timeout_secs);

        // Filter tools based on policy and enforce anti-tamper exclusions
        let filtered_tools = {
            let base: Vec<Arc<dyn Tool>> = if let Some(ref policy) = agent_policy {
                let tool_names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
                let allowed_names: HashSet<String> = tool_names
                    .iter()
                    .filter(|name| policy.is_tool_allowed(name))
                    .map(|s| s.to_string())
                    .collect();
                tools
                    .into_iter()
                    .filter(|t| allowed_names.contains(t.name()))
                    .collect()
            } else {
                tools
            };
            base.into_iter()
                .filter(|t| !SUBAGENT_EXCLUDED_TOOLS.contains(&t.name()))
                .collect()
        };

        let role_label = role.unwrap_or_else(|| agent_id.clone());
        let task_header = match team_task {
            Some(ref t) if !t.is_empty() => format!("\nOverall Team Task: {}\n", t),
            _ => String::new(),
        };
        let custom_system_prompt = format!(
            "You are a specialized sub-agent ({}) working as part of an autonomous team.{}Your Role: {}\n\
             Complete your assigned task thoroughly. Use available tools as needed.\n\
             Report your findings and results clearly.",
            role_label, task_header, role_label
        );

        let resolved_session_id = session_id.unwrap_or_else(|| format!("team-{}", agent_id));
        // Caller-provided team id (not parsed back out of the session id —
        // ids contain dashes, so the round-trip is ambiguous). Routes budget
        // telemetry into the team event stream and parents the agent's
        // persisted session under the team.
        let team_id_for_events = team_id.unwrap_or_default();

        let config = QueryEngineConfig {
            tool_registry: None,
            tool_health: Some(std::sync::Arc::clone(&kit.tool_health)),
            cwd,
            tools: filtered_tools,
            excluded_tools: vec![],
            api_client,
            model,
            thinking_config: ThinkingConfig::Disabled,
            max_turns: Some(max_turns),
            max_budget_usd: max_budget,
            verbose: false,
            custom_system_prompt: Some(custom_system_prompt),
            append_system_prompt: select_subagent_append_prompt(
                kit.lean_subagent_context,
                &kit.append_system_prompt,
                &kit.append_system_prompt_subagent,
            ),
            session_id: Some(resolved_session_id.clone()),
            fallback_models: kit.fallback_models.clone(),
            max_retries_per_model: kit.max_retries_per_model,
            context_window: kit.context_window,
            auto_compact_threshold_ratio: kit.auto_compact_threshold_ratio,
            max_tokens: kit.max_tokens,
            micro_compact: kit.micro_compact,
            max_tokens_budget,
            parent_turn_id: None,
            agent_label: Some(format!("sub-agent:{}", role_label)),
            session_memory: None,
            file_cache: kit.file_cache.clone(),
            tool_result_store: kit.tool_result_store.clone(),
            // Headless rule source from teams.tool_permissions (None under
            // the read_only default): lets sub-agents use tools covered by
            // the operator's allow rules or bypass, while an uncovered Ask
            // still fails closed instead of prompting.
            permission: kit.permission.clone(),
            telemetry: kit.telemetry.clone(),
            evolution: kit.evolution.clone(),
            memory_store: kit.memory_store.clone(),
            sessions_dir: kit.sessions_dir.clone(),
            api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
        };

        let mut engine = QueryEngine::new(config);
        let mut rx = engine.submit_message(prompt).await;

        let mut final_text = String::new();
        let mut total_input_tokens: u64 = 0;
        let mut total_output_tokens: u64 = 0;
        let mut total_cost: f64 = 0.0;
        // Per-turn usage from TurnEnd events. Fallback spend record for
        // error paths where the terminal Result never arrives.
        let mut turn_input_tokens: u64 = 0;
        let mut turn_output_tokens: u64 = 0;
        let mut turn_count: u32 = 0;
        // Stashed on EngineEvent::Error; the terminal Result that follows
        // it carries the authoritative spend, so the pump keeps draining.
        let mut pending_error: Option<crate::engine::query_engine::EngineError> = None;
        // Files this agent authored during the run (FileWrite/FileEdit tool
        // calls). The artifact harvest consults this list so an
        // agent-written deliverable is never clobbered by the final message
        // (issue #82).
        let mut files_written: Vec<String> = Vec::new();
        // Every ToolUse event of the run (`turns` counts LLM turns, not tool
        // calls): emitted in the 24C usage extras (#161 item 2).
        let mut tool_calls: u32 = 0;
        // Set once the authoritative Result totals were folded into the team
        // budget ledger; error paths that never saw a Result record partials.
        let mut spend_recorded = false;

        // Policy wall-clock timeout wraps the whole event pump so agents
        // inherit `agent_timeout_secs` from the team policy.
        let pump = async {
            loop {
                tokio::select! {
                    // Check for abort. wait_for_abort (not a bare
                    // changed()) matters: the DAG spawn path drops the
                    // watch sender immediately, and a dropped sender makes
                    // changed() resolve instantly — a bare arm here would
                    // busy-spin the whole agent run.
                    _ = crate::engine::wait_for_abort(abort_rx.clone()) => {
                        engine.abort();
                        // Aborted agents still burned budget: record their
                        // partial spend before returning.
                        if let Some(guard) = budget {
                            guard.record(
                                turn_input_tokens + turn_output_tokens,
                                total_cost,
                            );
                        }
                        return Err(TeamError::with_agent(
                            "aborted",
                            agent_id.clone(),
                            "Agent execution was aborted",
                        )
                        .with_spend(turn_input_tokens + turn_output_tokens, total_cost));
                    }

                    // Process events
                    event = rx.recv() => {
                        match event {
                            Some(EngineEvent::AssistantChunk { content, .. }) => {
                                final_text.push_str(&content);
                            }
                            Some(EngineEvent::TurnEnd {
                                turn_id,
                                input_tokens,
                                output_tokens,
                                ..
                            }) => {
                                turn_count = turn_count.max(turn_id);
                                turn_input_tokens += input_tokens;
                                turn_output_tokens += output_tokens;
                                // Live team-budget enforcement: check the
                                // shared ledger plus this agent's not-yet-
                                // recorded per-turn spend at every turn
                                // boundary, so a runaway agent stops here
                                // instead of at team close (issue #162 item 6).
                                if let Some(guard) = budget {
                                    if let Some(reason) = guard.breach_reason(
                                        turn_input_tokens + turn_output_tokens,
                                    ) {
                                        engine.abort();
                                        guard.record(
                                            turn_input_tokens + turn_output_tokens,
                                            total_cost,
                                        );
                                        return Err(team_budget_trip_error(
                                            &agent_id,
                                            reason,
                                            turn_input_tokens + turn_output_tokens,
                                            total_cost,
                                        ));
                                    }
                                }
                            }
                            Some(EngineEvent::ToolUse {
                                tool_name, input, ..
                            }) => {
                                tool_calls += 1;
                                if matches!(tool_name.as_str(), "FileWrite" | "FileEdit") {
                                    if let Some(path) =
                                        input.get("file_path").and_then(|v| v.as_str())
                                    {
                                        if !files_written.iter().any(|p| p == path) {
                                            files_written.push(path.to_string());
                                        }
                                    }
                                }
                            }
                            // Budget telemetry (50/75/90% crossings) and
                            // other non-fatal warnings surface in the team
                            // event stream so the cockpit shows pressure
                            // before an agent dies.
                            Some(EngineEvent::SystemWarning { message }) => {
                                if let Some(ref tx) = event_tx {
                                    let _ = tx.send(TeamEvent::AgentProgress {
                                        team_id: team_id_for_events.clone(),
                                        agent_id: agent_id.clone(),
                                        status: message,
                                        current_tool: None,
                                        turns: turn_count,
                                    });
                                }
                            }
                            Some(EngineEvent::Result(result)) => {
                                if let Some(text) = result.text {
                                    final_text = text;
                                }
                                // The Result usage is the authoritative
                                // cumulative total for the whole query.
                                total_input_tokens = result.usage.input_tokens;
                                total_output_tokens = result.usage.output_tokens;
                                total_cost = result.total_cost_usd;
                                // Authoritative point of the team budget
                                // ledger: fires exactly once per agent (the
                                // arm breaks the pump loop).
                                if let Some(guard) = budget {
                                    guard.record(
                                        total_input_tokens + total_output_tokens,
                                        total_cost,
                                    );
                                }
                                spend_recorded = true;
                                break;
                            }
                            Some(EngineEvent::Error(err)) => {
                                // Not terminal for the pump: the query loop
                                // sends the authoritative Result right after
                                // (send_terminal_result), so keep draining.
                                pending_error = Some(err);
                            }
                            None => break,
                            _ => {}
                        }
                    }
                }
            }
            if let Some(err) = pending_error {
                // The pump ended without a Result: the per-turn sums are the
                // only spend seen, so fold them in before surfacing the error
                // (a Result-bearing run already recorded at its Result).
                if let Some(guard) = budget {
                    if !spend_recorded {
                        guard.record(turn_input_tokens + turn_output_tokens, total_cost);
                    }
                }
                return Err(finalize_team_error(
                    err,
                    &agent_id,
                    turn_input_tokens + turn_output_tokens,
                    total_input_tokens + total_output_tokens,
                    total_cost,
                ));
            }
            Ok(())
        };

        let pump_result = if let Some(secs) = agent_timeout_secs {
            match tokio::time::timeout(std::time::Duration::from_secs(secs), pump).await {
                Ok(res) => res,
                Err(_) => {
                    // The dropped pump no longer drains events; stop the engine
                    // so the spawned query loop winds down too.
                    engine.abort();
                    // Timed-out agents still burned budget: the pump never
                    // reached its Result, so record the per-turn partials.
                    if let Some(guard) = budget {
                        guard.record(turn_input_tokens + turn_output_tokens, total_cost);
                    }
                    Err(TeamError::with_agent(
                        "agent_timeout",
                        agent_id.clone(),
                        format!("Agent exceeded its {}s timeout", secs),
                    )
                    .with_spend(turn_input_tokens + turn_output_tokens, total_cost))
                }
            }
        } else {
            pump.await
        };

        // Always sync messages back and persist snapshot even on failure/timeout for post-mortem auditability
        engine.sync_messages().await;

        let sessions_dir = kit
            .sessions_dir
            .clone()
            .unwrap_or_else(crate::engine::session_persistence::default_sessions_dir);
        let now = chrono::Utc::now().to_rfc3339();
        let parent_id = if team_id_for_events.is_empty() {
            None
        } else {
            Some(team_id_for_events.clone())
        };
        let state = crate::engine::session_persistence::PersistedSession {
            schema_version: crate::engine::session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: resolved_session_id.clone(),
            cwd: engine.get_cwd().to_string_lossy().to_string(),
            model: engine.get_model().to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: engine.get_messages().to_vec(),
            memory_summary: None,
            session_type: crate::engine::session_persistence::SessionType::TeamAgent,
            parent_id,
        };
        let _ =
            crate::engine::session_persistence::persist_session_state_async(sessions_dir, state)
                .await;

        // Build result
        let usage = AgentUsage::new(total_input_tokens, total_output_tokens);
        let duration_ms = start_time.elapsed().as_millis() as u64;
        // Record both success and failure (mirrors dispatch.remote's `ok`
        // field) — an operator watching the feed must see failed sub-agents
        // too, so emit before the error propagation below. 24C adds the
        // `model` id via the pure payload helper.
        let mut completed = FeedEvent::new(EventKind::TaskCompleted)
            .agent(agent_id.clone())
            .extra("ok", serde_json::json!(pump_result.is_ok()));
        for (key, value) in usage_extras_json(
            total_input_tokens,
            total_output_tokens,
            total_cost,
            duration_ms,
            turn_count,
            engine.get_model(),
            tool_calls,
        ) {
            completed = completed.extra(key, value);
        }
        emit_global(completed);

        // Propagate execution error if the agent failed, timed out, or aborted
        pump_result?;

        let mut result = AgentResult::success(agent_id.clone(), final_text)
            .with_usage(usage)
            .with_cost(total_cost)
            .with_duration(duration_ms)
            .with_turns(turn_count);
        result.files_written = files_written;

        Ok(result)
    }

    /// Get the status of a team.
    pub async fn get_team_status(&self, team_id: &str) -> Option<AgentTeam> {
        self.teams.read().await.get(team_id).cloned()
    }

    /// List all teams.
    pub async fn list_teams(&self) -> Vec<AgentTeam> {
        self.teams.read().await.values().cloned().collect()
    }

    /// Abort a running team.
    pub async fn abort_team(&self, team_id: &str) -> bool {
        // Send abort signal
        if let Some(tx) = self.abort_handles.read().await.get(team_id) {
            let _ = tx.send(true);
        }

        // Update team status
        if let Some(team) = self.teams.write().await.get_mut(team_id) {
            if team.status == TeamStatus::Running {
                team.abort("User requested abort");
                // 24C: an aborted run still burned tokens — emit its rollup.
                self.emit_team_rollup(team, false);
                return true;
            }
        }

        false
    }

    /// Collect results from all completed agents in a team.
    pub async fn collect_results(&self, team_id: &str) -> Option<HashMap<String, String>> {
        self.teams
            .read()
            .await
            .get(team_id)
            .map(|team| team.collect_results())
    }

    /// Collect structured results from a team execution.
    ///
    /// Returns a TeamResults object with comprehensive metadata including
    /// total usage, cost, duration, and per-agent results.
    pub async fn collect_team_results(
        &self,
        team_id: &str,
    ) -> Option<crate::engine::team::policy::TeamResults> {
        use crate::engine::team::policy::{AgentResult, TeamResults};

        let team = self.teams.read().await.get(team_id).cloned()?;

        let mut results = TeamResults::with_team_id(team_id);

        for agent in &team.agents {
            let agent_result = match agent.status {
                SubAgentStatus::Completed => {
                    let mut result = AgentResult::success(
                        agent.id.clone(),
                        agent.result.clone().unwrap_or_default(),
                    );
                    result.cost_usd = agent.cost_usd;
                    result
                }
                SubAgentStatus::Failed => {
                    AgentResult::failure(agent.id.clone(), agent.error.clone().unwrap_or_default())
                }
                SubAgentStatus::Skipped => {
                    let mut result =
                        AgentResult::failure(agent.id.clone(), "Agent was skipped".to_string());
                    result.metadata.insert(
                        "skip_reason".to_string(),
                        serde_json::json!(agent
                            .metadata
                            .get("skip_reason")
                            .unwrap_or(&"Unknown".to_string())),
                    );
                    result
                }
                _ => continue, // Skip pending/running agents
            };
            results.add_result(agent_result);
        }

        results.build_combined_text();
        Some(results)
    }

    /// Get the policy for a team.
    pub fn get_team_policy(&self, team: &AgentTeam) -> crate::engine::team::policy::TeamPolicy {
        team.shared_state
            .get("policy")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_else(|| self.default_policy.clone())
    }

    /// Remove a completed team from the manager.
    pub async fn remove_team(&self, team_id: &str) -> Option<AgentTeam> {
        self.teams.write().await.remove(team_id)
    }

    /// Build an agent policy, respecting any per-agent overrides in metadata
    /// (`allowed_tools`, `max_turns`, `max_tokens`, `max_cost_usd`,
    /// `timeout_secs`).
    pub fn build_agent_policy(
        team_policy: &crate::engine::team::policy::TeamPolicy,
        agent: Option<&SubAgent>,
    ) -> crate::engine::team::policy::AgentPolicy {
        let mut policy = crate::engine::team::policy::AgentPolicy::from_team_policy(team_policy);
        if let Some(agent) = agent {
            if let Some(allowed) = agent.metadata.get("allowed_tools") {
                let tools: HashSet<String> = allowed
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !tools.is_empty() {
                    policy.allowed_tools = tools;
                }
            }
            if let Some(turns_str) = agent.metadata.get("max_turns") {
                if let Ok(turns) = turns_str.parse::<u32>() {
                    policy.max_turns = turns;
                }
            }
            if let Some(tokens_str) = agent.metadata.get("max_tokens") {
                if let Ok(tokens) = tokens_str.parse::<u64>() {
                    policy.max_tokens = Some(tokens);
                }
            }
            if let Some(cost_str) = agent.metadata.get("max_cost_usd") {
                if let Ok(cost) = cost_str.parse::<f64>() {
                    if cost > 0.0 {
                        policy.max_cost_usd = Some(cost);
                    }
                }
            }
            if let Some(secs_str) = agent.metadata.get("timeout_secs") {
                if let Ok(secs) = secs_str.parse::<u64>() {
                    if secs > 0 {
                        policy.timeout_secs = secs;
                    }
                }
            }
        }
        policy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::client::ApiClientConfig;

    fn make_api_client() -> Arc<UnifiedClient> {
        Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        }))
    }

    #[tokio::test]
    async fn test_execute_metadata_hook_runs_inline_follow_up() {
        // (follow-up prompt, cwd) captured per spawned wake session.
        type CapturedRuns = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;
        let temp_dir = tempfile::tempdir().unwrap();
        let wake_dir = tempfile::tempdir().unwrap();
        let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
            wake_dir.path().join("wake.json"),
        ));
        let prompts: CapturedRuns = Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompts_clone = Arc::clone(&prompts);
        let runner: crate::engine::wake::WakeRunner =
            Arc::new(move |prompt: String, cwd: Option<String>| {
                prompts_clone.lock().unwrap().push((prompt, cwd));
                tokio::spawn(async move { "ok".to_string() })
            });
        wake.set_runner(runner);

        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.wake = Some(wake);
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            temp_dir.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        );

        let mut team = executor
            .create_team("Hooked team".to_string(), TeamConfig::default())
            .await
            .unwrap();
        executor
            .add_parallel_agents(&mut team, 1, "analyze the tree")
            .await
            .unwrap();
        team.metadata.insert(
            crate::engine::wake::WAKE_COMPLETION_HOOK_KEY.to_string(),
            "summarize what happened".to_string(),
        );
        // create_team defaults the cwd to the executor's default_cwd
        // (temp_dir here) — the inline follow-up must run there.
        let expected_cwd = team.cwd.clone();

        let _result = executor.execute(team).await;

        // The hook text names no subscription: it must run as an inline
        // follow-up seeded with the team outcome and the team's cwd.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if !prompts.lock().unwrap().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "inline follow-up never ran"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let (prompt, cwd) = prompts.lock().unwrap()[0].clone();
        assert!(prompt.starts_with("summarize what happened"));
        assert!(prompt.contains("finished"), "got: {prompt}");
        assert_eq!(
            cwd.as_deref(),
            expected_cwd.as_deref(),
            "follow-up must run in the team's cwd"
        );
    }

    fn make_executor() -> TeamExecutor {
        let api_client = make_api_client();
        let tools: Vec<Arc<dyn Tool>> = vec![];
        TeamExecutor::new(
            api_client,
            tools,
            PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
            crate::engine::kit::HeadlessEngineKit::for_test(),
        )
    }

    #[test]
    fn close_team_marks_and_reports() {
        // make_executor() keeps telemetry_emit = true; emit_global is a
        // no-op in lib tests (feed global uninstalled), so this pins the
        // marking semantics without I/O.
        let executor = make_executor();
        let mut team = AgentTeam::new("team-1", "close me");
        team.started_at = Some("2026-10-15T00:00:00Z".to_string());
        // Fail path: status Failed + completed_at stamped.
        assert!(!executor.close_team(&mut team, Some("boom")));
        assert_eq!(team.status, TeamStatus::Failed);
        assert!(team.completed_at.is_some());
        // Complete path: status Completed.
        let mut team = AgentTeam::new("team-2", "close me too");
        assert!(executor.close_team(&mut team, None));
        assert_eq!(team.status, TeamStatus::Completed);
        assert!(team.completed_at.is_some());
    }

    #[tokio::test]
    async fn test_create_team() {
        let executor = make_executor();

        let team = executor
            .create_team("Analyze codebase".to_string(), TeamConfig::default())
            .await
            .unwrap();

        assert_eq!(team.status, TeamStatus::Pending);
        assert_eq!(team.mode, TeamMode::Parallel);
        assert!(team.agents.is_empty());
    }

    #[tokio::test]
    async fn test_create_team_with_config() {
        let executor = make_executor();

        let config = TeamConfig {
            name: Some("Test Team".to_string()),
            mode: TeamMode::Sequence,
            budget: Some(TeamBudget {
                max_cost_usd: Some(1.0),
                max_tokens: Some(10000),
                max_time_secs: Some(60),
            }),
            cwd: Some("/home/user".to_string()),
            model: Some("claude-opus-4-20250514".to_string()),
            max_turns: Some(5),
            policy: None,
            worktree: None,
        };

        let team = executor
            .create_team("Complex task".to_string(), config)
            .await
            .unwrap();

        assert_eq!(team.name, Some("Test Team".to_string()));
        assert_eq!(team.mode, TeamMode::Sequence);
        assert!(team.budget.is_some());
        assert_eq!(team.cwd, Some("/home/user".to_string()));
    }

    #[tokio::test]
    async fn test_create_team_with_worktree_config() {
        let executor = make_executor();

        let config = TeamConfig::default().with_worktree_isolation(true);

        let team = executor
            .create_team("Worktree test".to_string(), config)
            .await
            .unwrap();

        assert!(team.is_worktree_isolated());
        assert!(team.worktree.as_ref().unwrap().enabled);
    }

    #[tokio::test]
    async fn test_add_parallel_agents() {
        let executor = make_executor();

        let mut team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();

        executor
            .add_parallel_agents(&mut team, 3, "Analyze module")
            .await
            .unwrap();

        assert_eq!(team.agents.len(), 3);
        assert_eq!(team.agents[0].id, "agent-0");
        assert_eq!(team.agents[1].id, "agent-1");
        assert_eq!(team.agents[2].id, "agent-2");
    }

    #[tokio::test]
    async fn test_add_agent() {
        let executor = make_executor();

        let mut team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();

        let agent = SubAgent::new("custom-agent", "Do something specific");
        executor.add_agent(&mut team, agent).await.unwrap();

        assert_eq!(team.agents.len(), 1);
        assert_eq!(team.agents[0].id, "custom-agent");
    }

    #[tokio::test]
    async fn test_add_agent_to_running_team_fails() {
        let executor = make_executor();

        let mut team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();

        team.start();

        let agent = SubAgent::new("agent-1", "Task");
        let result = executor.add_agent(&mut team, agent).await;

        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code, "invalid_state");
    }

    #[tokio::test]
    async fn test_get_team_status() {
        let executor = make_executor();

        let team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();
        let team_id = team.id.clone();

        let retrieved = executor.get_team_status(&team_id).await;
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().id, team_id);
    }

    #[tokio::test]
    async fn test_get_team_status_not_found() {
        let executor = make_executor();

        let retrieved = executor.get_team_status("nonexistent").await;
        assert!(retrieved.is_none());
    }

    #[tokio::test]
    async fn test_list_teams() {
        let executor = make_executor();

        let _team1 = executor
            .create_team("Task 1".to_string(), TeamConfig::default())
            .await
            .unwrap();
        let _team2 = executor
            .create_team("Task 2".to_string(), TeamConfig::default())
            .await
            .unwrap();

        let teams = executor.list_teams().await;
        assert_eq!(teams.len(), 2);
    }

    #[tokio::test]
    async fn test_remove_team() {
        let executor = make_executor();

        let team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();
        let team_id = team.id.clone();

        let removed = executor.remove_team(&team_id).await;
        assert!(removed.is_some());

        let retrieved = executor.get_team_status(&team_id).await;
        assert!(retrieved.is_none());
    }

    #[tokio::test]
    async fn test_execute_empty_team_fails() {
        let executor = make_executor();

        let team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();

        let result = executor.execute(team).await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("no agents"));
    }

    #[tokio::test]
    async fn test_execute_already_running_team_fails() {
        let executor = make_executor();

        let mut team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();

        let agent = SubAgent::new("agent-1", "Task");
        team.add_agent(agent);
        team.start();

        let result = executor.execute(team).await;
        assert!(!result.success);
        assert!(result.error.unwrap().contains("already"));
    }

    #[tokio::test]
    async fn test_team_result_serialization() {
        let team = AgentTeam::new("team-1", "Task");
        let result = TeamResult {
            team,
            success: true,
            error: None,
            duration_ms: 1000,
        };

        let json = serde_json::to_string(&result).unwrap();
        let deserialized: TeamResult = serde_json::from_str(&json).unwrap();

        assert!(deserialized.success);
        assert_eq!(deserialized.duration_ms, 1000);
    }

    #[tokio::test]
    async fn test_team_error_display() {
        let error = TeamError::with_agent("test_error", "agent-1", "Something went wrong");

        let display = format!("{}", error);
        assert!(display.contains("test_error"));
        assert!(display.contains("agent-1"));
        assert!(display.contains("Something went wrong"));
    }

    #[tokio::test]
    async fn test_team_config_default() {
        let config = TeamConfig::default();

        assert!(config.name.is_none());
        assert_eq!(config.mode, TeamMode::Parallel);
        assert!(config.budget.is_none());
        assert!(config.cwd.is_none());
        assert!(config.model.is_none());
        assert_eq!(config.max_turns, Some(50));
    }

    #[tokio::test]
    async fn test_abort_team() {
        let executor = make_executor();

        let team = executor
            .create_team("Task".to_string(), TeamConfig::default())
            .await
            .unwrap();
        let team_id = team.id.clone();

        // Team is pending, not running, so abort should return false
        let aborted = executor.abort_team(&team_id).await;
        assert!(!aborted);
    }

    #[tokio::test]
    async fn test_team_streaming_events_emission() {
        let (tx, mut rx) = broadcast::channel(128);
        let executor = make_executor().with_event_sender(tx);

        let mut team = executor
            .create_team("Streaming Task".to_string(), TeamConfig::default())
            .await
            .unwrap();
        executor
            .add_parallel_agents(&mut team, 2, "worker")
            .await
            .unwrap();

        let team_id = team.id.clone();
        let exec_handle = tokio::spawn(async move { executor.execute(team).await });

        // Collect emitted events
        let mut events = Vec::new();
        while let Ok(event) = rx.recv().await {
            events.push(event.clone());
            if matches!(event, TeamEvent::Completed { .. }) {
                break;
            }
        }

        let _ = exec_handle.await.unwrap();

        // Verify events were emitted in proper sequence
        assert!(!events.is_empty());
        assert!(
            matches!(&events[0], TeamEvent::Started { team_id: tid, mode, agent_count, wave_count }
            if tid == &team_id && mode == "parallel" && *agent_count == 2 && *wave_count == 1)
        );

        let has_wave_started = events
            .iter()
            .any(|e| matches!(e, TeamEvent::WaveStarted { wave_index: 0, .. }));
        assert!(has_wave_started);

        let has_wave_completed = events
            .iter()
            .any(|e| matches!(e, TeamEvent::WaveCompleted { wave_index: 0, .. }));
        assert!(has_wave_completed);

        let has_team_completed = events
            .iter()
            .any(|e| matches!(e, TeamEvent::Completed { team_id: tid, .. } if tid == &team_id));
        assert!(has_team_completed);
    }

    #[tokio::test]
    async fn test_team_checkpoint_pause_and_resume() {
        let gate = CheckpointGate::new(true); // step_by_step pauses after wave
        let (tx, mut rx) = broadcast::channel(128);
        let executor = make_executor()
            .with_event_sender(tx)
            .with_checkpoint_gate(gate.clone());

        let mut team = executor
            .create_team("Checkpoint Task".to_string(), TeamConfig::default())
            .await
            .unwrap();
        executor
            .add_parallel_agents(&mut team, 1, "worker")
            .await
            .unwrap();

        let exec_handle = tokio::spawn(async move { executor.execute(team).await });

        // Wait for wave paused event
        let mut paused = false;
        while let Ok(event) = rx.recv().await {
            if let TeamEvent::WavePaused { wave_index, .. } = event {
                assert_eq!(wave_index, 0);
                paused = true;
                break;
            }
        }
        assert!(paused);
        assert!(gate.is_paused());

        // Resume execution
        gate.resume();

        let result = exec_handle.await.unwrap();
        assert!(!gate.is_paused());
        // Agents without live API key fail execution hermetically, so team finishes in Failed
        assert!(matches!(
            result.team.status,
            TeamStatus::Completed | TeamStatus::Failed
        ));
    }

    #[tokio::test]
    async fn test_team_checkpoint_state_injection() {
        let gate = CheckpointGate::new(true);
        let (tx, mut rx) = broadcast::channel(128);
        let executor = make_executor()
            .with_event_sender(tx)
            .with_checkpoint_gate(gate.clone());

        let mut team = executor
            .create_team(
                "Injection Task".to_string(),
                TeamConfig {
                    mode: TeamMode::Sequence,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let a1 = SubAgent::new("agent-1", "Step 1");
        let a2 = SubAgent::new("agent-2", "Step 2");
        executor.add_agent(&mut team, a1).await.unwrap();
        executor.add_agent(&mut team, a2).await.unwrap();

        let exec_handle = tokio::spawn(async move { executor.execute(team).await });

        // Wait for wave 0 paused event
        while let Ok(event) = rx.recv().await {
            if let TeamEvent::WavePaused { wave_index: 0, .. } = event {
                break;
            }
        }

        // Inject state during wave 0 pause
        gate.inject_state("injected_key", serde_json::json!("injected_val"))
            .await;
        gate.resume();

        // Wait for wave 1 pause or completed
        while let Ok(event) = rx.recv().await {
            if matches!(event, TeamEvent::WavePaused { wave_index: 1, .. }) {
                gate.resume();
                break;
            }
        }

        let result = exec_handle.await.unwrap();
        assert_eq!(
            result.team.shared_state.get("injected_key"),
            Some(&serde_json::json!("injected_val"))
        );
    }

    #[derive(Clone)]
    struct NamedMockTool(&'static str);

    #[async_trait::async_trait]
    impl Tool for NamedMockTool {
        fn name(&self) -> &str {
            self.0
        }
        fn prompt(&self) -> String {
            format!("Mock tool {}", self.0)
        }
        fn input_schema(&self) -> crate::tools::trait_def::JsonSchema {
            crate::tools::trait_def::JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            }
        }
        async fn call(
            &self,
            _input: serde_json::Value,
            _ctx: &crate::tools::trait_def::ToolContext,
            _progress: &dyn crate::tools::trait_def::ProgressSender,
        ) -> Result<crate::tools::trait_def::ToolResult, crate::tools::trait_def::ToolError>
        {
            Ok(crate::tools::trait_def::ToolResult {
                data: serde_json::json!("ok"),
                is_error: false,
            })
        }
    }

    #[test]
    fn test_subagent_toolset_excludes_memory_and_evolve() {
        // Regression (anti-tamper exclusion): the list matches by registry
        // name() and the self-improve builtin's registry name is "Evolve"
        // (`EvolveTool` is only the Rust type name). The list once said
        // "EvolveTool", a dead entry that let Evolve survive fixture and
        // sub-agent toolsets — resolve_without(SUBAGENT_EXCLUDED_TOOLS) is
        // the exact seam those runs use.
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(NamedMockTool("BashTool")),
            Arc::new(NamedMockTool("MemoryTool")),
            Arc::new(NamedMockTool("Evolve")),
            Arc::new(NamedMockTool("TeamTool")),
            Arc::new(NamedMockTool("AgentTool")),
            Arc::new(NamedMockTool("ToolSearchTool")),
            Arc::new(NamedMockTool("CustomTool")),
        ];

        let tool_source = crate::tools::registry::ToolSource::Static(tools.clone());
        let resolved = tool_source.resolve_without(SUBAGENT_EXCLUDED_TOOLS);
        let names: Vec<&str> = resolved.iter().map(|t| t.name()).collect();

        assert_eq!(names, vec!["BashTool", "CustomTool"]);
        assert!(!names.contains(&"MemoryTool"));
        assert!(!names.contains(&"Evolve"));
        assert!(!names.contains(&"TeamTool"));
        assert!(!names.contains(&"AgentTool"));
        assert!(!names.contains(&"ToolSearchTool"));
    }

    #[test]
    fn subagent_exclusion_list_pins_registry_names() {
        // Wire-or-remove for the exclusion list itself: entries are matched
        // against registry name()s, so a stale name is dead and silently
        // stops excluding. The exact contents are pinned; the names must
        // track the builtins' registry names (Evolve = the self-improve
        // builtin's name; see evolve_tool).
        assert_eq!(
            SUBAGENT_EXCLUDED_TOOLS,
            &[
                "TeamTool",
                "AgentTool",
                "ToolSearchTool",
                "MemoryTool",
                "Evolve"
            ]
        );
    }

    #[tokio::test]
    async fn test_execute_single_agent_writes_scoped_transcript() {
        let temp_dir = tempfile::tempdir().unwrap();
        // macOS tempdir ancestors are symlinks (/var -> private/var) which
        // the storage symlink guard rejects; inject the canonical root.
        let root = temp_dir.path().canonicalize().unwrap();
        let sessions_dir = root.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();

        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(sessions_dir.clone());

        let api_client = make_api_client();
        let (_abort_tx, abort_rx) = watch::channel(false);

        // Execute single agent with a deterministic session_id
        let session_id = "team-test1-worker0".to_string();
        let _ = TeamExecutor::execute_single_agent(
            api_client,
            vec![],
            root,
            "test-model".to_string(),
            "Analyze project structure thoroughly".to_string(),
            abort_rx,
            None,
            "worker0".to_string(),
            kit,
            Some("Researcher".to_string()),
            Some("Overall task".to_string()),
            Some(session_id.clone()),
            Some("team-test".to_string()),
            None,
            None,
        )
        .await;

        // Verify transcript file was written at sessions_dir/team-test1-worker0.jsonl
        let transcript_path = sessions_dir.join(format!("{}.jsonl", session_id));
        assert!(
            transcript_path.exists(),
            "Transcript file must exist at {}",
            transcript_path.display()
        );

        // Read and verify transcript contents contain the submitted prompt
        let content = std::fs::read_to_string(&transcript_path).unwrap();
        assert!(!content.is_empty(), "Transcript must not be empty");
        assert!(content.contains("Analyze project structure thoroughly"));

        // Verify session state snapshot file was written at sessions_dir/team-test1-worker0.json
        let state_path = sessions_dir.join(format!("{}.json", session_id));
        assert!(
            state_path.exists(),
            "Session snapshot file must exist at {}",
            state_path.display()
        );

        // Verify load_session_state succeeds and contains the agent metadata
        let loaded =
            crate::engine::session_persistence::load_session_state(&sessions_dir, &session_id)
                .expect("Session state must load successfully");
        assert_eq!(loaded.session_id, session_id);
        assert_eq!(
            loaded.session_type,
            crate::engine::session_persistence::SessionType::TeamAgent
        );
        // The agent session is parented under the caller-provided team id.
        assert_eq!(loaded.parent_id, Some("team-test".to_string()));
    }

    #[tokio::test]
    async fn test_execute_dag_simple() {
        let executor = make_executor();
        let mut team = executor
            .create_team(
                "DAG Task".to_string(),
                TeamConfig {
                    mode: TeamMode::Dag,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let a1 = SubAgent::new("a1", "Task 1");
        let mut a2 = SubAgent::new("a2", "Task 2");
        a2 = a2.with_dependency("a1");

        executor.add_agent(&mut team, a1).await.unwrap();
        executor.add_agent(&mut team, a2).await.unwrap();

        let result = executor.execute(team).await;
        // Verify root node a1 was dispatched (not stuck in Pending)
        let agent_a1 = result.team.get_agent("a1").unwrap();
        assert_ne!(agent_a1.status, SubAgentStatus::Pending);

        // Verify dependent node a2 was properly marked as Skipped because a1 failed hermetically
        let agent_a2 = result.team.get_agent("a2").unwrap();
        assert_eq!(agent_a2.status, SubAgentStatus::Skipped);
        assert_eq!(
            agent_a2.metadata.get("skip_reason"),
            Some(&"Dependency failed".to_string())
        );

        assert!(!result.success);
        assert!(result.error.is_some());
    }

    #[test]
    fn test_build_agent_policy_with_metadata() {
        let team_policy = crate::engine::team::policy::TeamPolicy {
            max_turns_per_agent: 10,
            ..Default::default()
        };

        let mut agent = SubAgent::new("scanner", "Scan codebase");
        agent.metadata.insert(
            "allowed_tools".to_string(),
            "FileReadTool,GrepTool".to_string(),
        );
        agent
            .metadata
            .insert("max_turns".to_string(), "25".to_string());

        let policy = TeamExecutor::build_agent_policy(&team_policy, Some(&agent));
        assert_eq!(policy.max_turns, 25);
        assert!(policy.is_tool_allowed("FileReadTool"));
        assert!(policy.is_tool_allowed("GrepTool"));
        assert!(!policy.is_tool_allowed("BashTool"));
    }

    #[test]
    fn test_build_agent_policy_per_agent_token_and_timeout_overrides() {
        let team_policy = crate::engine::team::policy::TeamPolicy::default();

        let mut agent = SubAgent::new("heavy_worker", "Edit files and run tests");
        agent
            .metadata
            .insert("max_tokens".to_string(), "400000".to_string());
        agent
            .metadata
            .insert("timeout_secs".to_string(), "1800".to_string());

        let policy = TeamExecutor::build_agent_policy(&team_policy, Some(&agent));
        assert_eq!(policy.max_tokens, Some(400_000));
        assert_eq!(policy.timeout_secs, 1800);

        // Team-level defaults still apply when the agent overrides nothing.
        let plain = SubAgent::new("plain_worker", "Simple task");
        let policy = TeamExecutor::build_agent_policy(&team_policy, Some(&plain));
        assert_eq!(policy.max_tokens, team_policy.max_tokens_per_agent);
        assert_eq!(policy.timeout_secs, team_policy.agent_timeout_secs);
    }

    #[test]
    fn test_build_agent_policy_per_agent_cost_override() {
        // Fixture runs (and any other per-agent budget metadata) tighten the
        // cost cap below the team-policy default; the query loop enforces
        // `max_cost_usd` via its budget_exceeded path.
        let team_policy = crate::engine::team::policy::TeamPolicy::default();

        let mut agent = SubAgent::new("frugal_worker", "Brief task");
        agent
            .metadata
            .insert("max_cost_usd".to_string(), "0.5".to_string());
        let policy = TeamExecutor::build_agent_policy(&team_policy, Some(&agent));
        assert_eq!(policy.max_cost_usd, Some(0.5));

        // Non-positive or unparseable values are ignored (team default wins).
        for bad in ["0", "-1", "oops"] {
            let mut agent = SubAgent::new("bad_worker", "Task");
            agent
                .metadata
                .insert("max_cost_usd".to_string(), bad.to_string());
            let policy = TeamExecutor::build_agent_policy(&team_policy, Some(&agent));
            assert_eq!(policy.max_cost_usd, team_policy.max_cost_per_agent);
        }
    }

    #[test]
    fn test_mark_budget_exhausted_flags_only_budget_deaths() {
        let mut agent = SubAgent::new("worker", "Task");

        let budget_death = TeamError::with_agent(
            crate::engine::team::executor::BUDGET_EXCEEDED_CODE,
            "worker",
            "Query reached: stopped after 6 turn(s), 50000 tokens",
        )
        .with_spend(80_000, 0.26);
        mark_budget_exhausted(&mut agent, &budget_death);
        assert_eq!(
            agent.metadata.get("budget_exhausted").map(String::as_str),
            Some("true")
        );
        assert_eq!(agent.tokens_used, 80_000);

        // Generic failures must not carry the marker.
        let mut agent = SubAgent::new("worker", "Task");
        let other = TeamError::with_agent("api_error", "worker", "boom");
        mark_budget_exhausted(&mut agent, &other);
        assert!(!agent.metadata.contains_key("budget_exhausted"));
    }

    #[test]
    fn test_finalize_team_error_prefers_authoritative_result_spend() {
        // Budget death: the terminal Result followed the Error, so its
        // cumulative cost/tokens win over the per-turn sums.
        let err = crate::engine::query_engine::EngineError {
            code: crate::engine::team::executor::BUDGET_EXCEEDED_CODE.to_string(),
            message: "Query cost budget reached: stopped after 6 turn(s)".to_string(),
            details: None,
        };
        let team_error = finalize_team_error(err, "worker", 40_000, 82_000, 0.31);
        assert_eq!(team_error.code, "budget_exceeded");
        assert_eq!(team_error.agent_id.as_deref(), Some("worker"));
        assert_eq!(team_error.tokens_used, 82_000);
        assert!((team_error.cost_usd - 0.31).abs() < 1e-9);

        // Fatal death with no following Result: per-turn sums are the
        // fallback and cost stays at its recorded (zero) value.
        let err = crate::engine::query_engine::EngineError {
            code: "api_error".to_string(),
            message: "boom".to_string(),
            details: None,
        };
        let team_error = finalize_team_error(err, "worker", 12_345, 0, 0.0);
        assert_eq!(team_error.tokens_used, 12_345);
        assert_eq!(team_error.cost_usd, 0.0);
    }

    #[test]
    fn test_extract_artifact_content_fenced_code_block() {
        let text = "Here is the resulting HTML:\n```html\n<!DOCTYPE html><html><body>Audit</body></html>\n```\nDone!";
        let target = Path::new("report.html");
        let content = TeamExecutor::extract_artifact_content(text, target);
        assert_eq!(content, "<!DOCTYPE html><html><body>Audit</body></html>");
    }

    #[test]
    fn test_extract_artifact_content_html_tag_fallback() {
        let text = "The final document:\n<!DOCTYPE html>\n<html><head><title>Test</title></head><body>OK</body></html>\nEnjoy!";
        let target = Path::new("report.html");
        let content = TeamExecutor::extract_artifact_content(text, target);
        assert_eq!(
            content,
            "<!DOCTYPE html>\n<html><head><title>Test</title></head><body>OK</body></html>"
        );
    }

    #[test]
    fn test_extract_artifact_content_plain_markdown() {
        let text = "# Audit Summary\n\nAll clear.";
        let target = Path::new("report.md");
        let content = TeamExecutor::extract_artifact_content(text, target);
        assert_eq!(content, "# Audit Summary\n\nAll clear.");
    }

    #[test]
    fn test_extract_artifact_content_markdown_alias_and_nested_code() {
        let text = "Here is the deliverable report:\n```markdown\n# Audit Report\n\n```bash\ncargo test\n```\n\nAll tests passed.\n```\nHope that helps!";
        let target = Path::new("report.md");
        let content = TeamExecutor::extract_artifact_content(text, target);
        assert_eq!(
            content,
            "# Audit Report\n\n```bash\ncargo test\n```\n\nAll tests passed."
        );
    }

    #[test]
    fn test_extract_artifact_content_code_alias() {
        let text = "Implementation:\n```rust\npub fn calculate() -> u64 {\n    42\n}\n```\nDone.";
        let target = Path::new("src/calc.rs");
        let content = TeamExecutor::extract_artifact_content(text, target);
        assert_eq!(content, "pub fn calculate() -> u64 {\n    42\n}");
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_hermetic() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let mut agent = SubAgent::new("doc-agent", "Generate report")
            .with_output_file("docs/history/test_report.html");

        let text = "Output:\n```html\n<h1>Report Title</h1>\n```";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        TeamExecutor::maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let expected_file = cwd.join("docs/history/test_report.html");
        assert!(expected_file.exists());
        let saved_text = tokio::fs::read_to_string(&expected_file).await.unwrap();
        assert_eq!(saved_text, "<h1>Report Title</h1>");
        // Compare as Paths: the saved metadata carries the platform-native
        // separator (`\` on Windows), the literal above uses `/`.
        assert_eq!(
            agent
                .metadata
                .get("saved_artifact")
                .map(std::path::PathBuf::from),
            Some(expected_file.clone())
        );

        let event = rx.try_recv().unwrap();
        match event {
            TeamEvent::ArtifactSaved {
                team_id,
                agent_id,
                path,
                bytes,
            } => {
                assert_eq!(team_id, "team-test");
                assert_eq!(agent_id, "doc-agent");
                assert_eq!(std::path::PathBuf::from(path), expected_file);
                assert_eq!(bytes, "<h1>Report Title</h1>".len());
            }
            _ => panic!("Expected ArtifactSaved event, got {:?}", event),
        }
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_registers_in_catalog() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();
        let catalog = Arc::new(crate::engine::catalog::CatalogStore::new_in_memory());

        let mut agent = SubAgent::new("doc-agent", "Generate report")
            .with_output_file("docs/history/test_report.html");

        let text = "Output:\n```html\n<h1>Catalog Title</h1>\n```";
        let (tx, _rx) = tokio::sync::broadcast::channel(10);

        TeamExecutor::maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-catalog-test",
            &Some(Arc::clone(&catalog)),
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let urn = agent.metadata.get("artifact_urn").unwrap();
        let entry = catalog.get(urn).await.unwrap();
        assert_eq!(
            entry.category,
            crate::engine::catalog::IndexCategory::Artifact
        );
        assert_eq!(
            entry.provenance.team_id,
            Some("team-catalog-test".to_string())
        );
        assert_eq!(entry.provenance.agent_id, Some("doc-agent".to_string()));
        assert_eq!(entry.size_bytes, "<h1>Catalog Title</h1>".len() as u64);
    }

    #[tokio::test]
    async fn test_maybe_persist_never_clobbers_agent_authored_deliverable() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let rel = "docs/history/agent_report.md";
        let target = cwd.join(rel);
        tokio::fs::create_dir_all(target.parent().unwrap())
            .await
            .unwrap();
        let authored = "# Real deliverable\n\n18 KB of agent-authored findings.";
        tokio::fs::write(&target, authored).await.unwrap();

        let mut agent = SubAgent::new("synthesis-agent", "Write the audit").with_output_file(rel);

        let final_message =
            "Compacted summary:\n```markdown\nReport written to docs/history/agent_report.md\n```";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        TeamExecutor::maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            final_message,
            &[rel.to_string()],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let preserved = tokio::fs::read_to_string(&target).await.unwrap();
        assert_eq!(
            preserved, authored,
            "agent-authored deliverable must never be clobbered by the harvest"
        );
        assert!(
            !agent.metadata.contains_key("saved_artifact"),
            "skipped harvest must not record artifact metadata"
        );
        let event = rx
            .try_recv()
            .expect("ArtifactConflict warning event expected");
        match event {
            TeamEvent::ArtifactConflict { policy, path, .. } => {
                assert_eq!(policy, "no_clobber_agent_authored");
                assert!(path.ends_with("agent_report.md"));
            }
            _ => panic!("Expected ArtifactConflict event, got {:?}", event),
        }
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_rejects_path_traversal() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let mut agent =
            SubAgent::new("evil-agent", "Escape cwd").with_output_file("../../escape.txt");

        let text = "malicious payload";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        TeamExecutor::maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let escaped_file = cwd.parent().unwrap().join("escape.txt");
        assert!(!escaped_file.exists());
        assert!(!agent.metadata.contains_key("saved_artifact"));
        let ev = rx
            .try_recv()
            .expect("TeamEvent::Error should be emitted on security rejection");
        assert!(matches!(ev, TeamEvent::Error { .. }));
    }
}

/// Select the append prompt for a team sub-agent: when `lean_enabled` and a
/// lean prompt are available, use the lean names-only variant (#141);
/// otherwise fall back to the full inherited prompt — exact pre-#141
/// behavior. Pure so the selection matrix is unit-testable.
fn select_subagent_append_prompt(
    lean_enabled: bool,
    full: &Option<String>,
    lean: &Option<String>,
) -> Option<String> {
    if lean_enabled {
        if let Some(lean_prompt) = lean {
            return Some(lean_prompt.clone());
        }
    }
    full.clone()
}

#[cfg(test)]
mod select_subagent_append_prompt_tests {
    use super::select_subagent_append_prompt;
    use super::*;

    fn full() -> Option<String> {
        Some("FULL: skills + profile + team guidance".to_string())
    }

    fn lean() -> Option<String> {
        Some("LEAN: names-only skills + profile".to_string())
    }

    #[test]
    fn lean_enabled_uses_lean_prompt() {
        assert_eq!(
            select_subagent_append_prompt(true, &full(), &lean()),
            lean()
        );
    }

    #[test]
    fn lean_disabled_restores_full_inheritance() {
        assert_eq!(
            select_subagent_append_prompt(false, &full(), &lean()),
            full()
        );
    }

    #[test]
    fn lean_enabled_falls_back_to_full_when_lean_missing() {
        assert_eq!(select_subagent_append_prompt(true, &full(), &None), full());
    }

    #[test]
    fn no_prompts_yields_none() {
        assert_eq!(select_subagent_append_prompt(true, &None, &None), None);
    }

    #[test]
    fn usage_extras_payload_includes_model_and_usage_keys() {
        let extras = usage_extras_json(10, 20, 0.5, 1_500, 3, "claude-sonnet-4-20250514", 7);
        let keys: Vec<&str> = extras.iter().map(|(k, _)| *k).collect();
        for key in [
            "tokens_in",
            "tokens_out",
            "cost_usd",
            "duration_ms",
            "turns",
            "model",
            "tool_calls",
        ] {
            assert!(keys.contains(&key), "missing usage key: {key}");
        }
        let model = extras
            .iter()
            .find(|(k, _)| *k == "model")
            .expect("model key");
        assert_eq!(model.1, serde_json::json!("claude-sonnet-4-20250514"));
        // #161 item 2: the tool-call count rides the same payload (turns
        // counts LLM turns, tool_calls counts every ToolUse event).
        let tool_calls = extras
            .iter()
            .find(|(k, _)| *k == "tool_calls")
            .expect("tool_calls key");
        assert_eq!(tool_calls.1, serde_json::json!(7));
    }

    #[test]
    fn rollup_fields_sums_agent_rows() {
        let rows = vec![
            AgentUsageRow {
                agent_id: "alpha".to_string(),
                status: "completed",
                tokens_total: 100,
                cost_usd: 0.50,
            },
            AgentUsageRow {
                agent_id: "beta".to_string(),
                status: "failed",
                tokens_total: 50,
                cost_usd: 0.25,
            },
        ];
        let rollup = rollup_fields(&rows, "team-1", false, Some(4_000));
        assert_eq!(rollup["rollup"], true);
        assert_eq!(rollup["team_id"], "team-1");
        assert_eq!(rollup["success"], false);
        assert_eq!(rollup["agents"], 2);
        assert_eq!(rollup["tokens_total"], 150);
        assert!((rollup["cost_usd"].as_f64().unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(rollup["duration_ms"], 4_000);
        let detail = rollup["agents_detail"].as_array().expect("agents_detail");
        assert_eq!(detail.len(), 2);
        assert_eq!(detail[0]["agent"], "alpha");
        assert_eq!(detail[0]["tokens"], 100);
        assert_eq!(detail[1]["status"], "failed");
        assert_eq!(detail[1]["cost_usd"], serde_json::json!(0.25));
    }

    #[test]
    fn rollup_fields_omits_duration_when_stamps_missing() {
        // A missing wall duration must be ABSENT, not a fabricated 0 —
        // "instant team" is a lie the panel would render as "0ms".
        let rollup = rollup_fields(&[], "team-1", true, None);
        assert!(rollup.get("duration_ms").is_none());
        assert_eq!(rollup["tokens_total"], 0);
        let detail = rollup["agents_detail"].as_array().expect("agents_detail");
        assert!(detail.is_empty());
    }

    #[test]
    fn team_rollup_event_carries_totals_and_detail() {
        let mut team = AgentTeam::new("team-1", "ship the thing");
        let mut done = SubAgent::new("alpha", "do alpha");
        done.complete("ok".to_string(), 100, 0.5);
        let mut broken = SubAgent::new("beta", "do beta");
        broken.fail("boom".to_string());
        broken.tokens_used = 50;
        broken.cost_usd = 0.25;
        team.agents = vec![done, broken];
        team.started_at = Some("2026-10-15T00:00:00Z".to_string());
        team.completed_at = Some("2026-10-15T00:00:02Z".to_string());

        let event = team_rollup_event(&team, false);
        assert_eq!(event.agent.as_deref(), Some("team-rollup"));
        let extras: serde_json::Value = event
            .extra
            .iter()
            .cloned()
            .collect::<serde_json::Map<String, serde_json::Value>>()
            .into();
        assert_eq!(extras["rollup"], true);
        assert_eq!(extras["success"], false);
        assert_eq!(extras["agents"], 2);
        assert_eq!(extras["tokens_total"], 150);
        assert!((extras["cost_usd"].as_f64().unwrap() - 0.75).abs() < 1e-9);
        assert_eq!(extras["duration_ms"], 2_000);
        let detail = extras["agents_detail"].as_array().expect("agents_detail");
        assert_eq!(detail[1]["status"], "failed");
        assert_eq!(detail[1]["tokens"], 50);
    }

    #[test]
    fn wall_duration_ms_parses_delta_and_none_on_missing_start() {
        let start = Some("2026-10-15T00:00:00Z".to_string());
        let end = Some("2026-10-15T00:00:02Z".to_string());
        assert_eq!(wall_duration_ms(&start, &end), Some(2000));
        // Either stamp missing => None (no fabricated durations).
        assert_eq!(wall_duration_ms(&None, &end), None);
        assert_eq!(wall_duration_ms(&start, &None), None);
    }
}

/// Live TeamBudget enforcement + telemetry extras (#161 item 2, #162 item 6).
/// Hermetic by construction: no LLM backend is reachable from lib tests, so
/// the spawn-level trips use a $0.00 cap (denial happens before any engine
/// starts) and the pump-side decision units are pure.
#[cfg(test)]
mod team_budget_tests {
    use super::*;
    use crate::api::client::ApiClientConfig;

    fn make_executor() -> TeamExecutor {
        TeamExecutor::new(
            make_api_client(),
            vec![],
            PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
            crate::engine::kit::HeadlessEngineKit::for_test(),
        )
    }

    fn make_api_client() -> Arc<UnifiedClient> {
        Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        }))
    }

    fn zero_cost_budget() -> TeamBudget {
        TeamBudget {
            max_cost_usd: Some(0.0),
            max_tokens: None,
            max_time_secs: None,
        }
    }

    /// Temp dir whose handed-out root is canonicalized so macOS `/var -> private/var`
    /// ancestors don't trip the symlink-prefix guard. In-tree symlinks stay untouched.
    struct CanonTestDir {
        _inner: tempfile::TempDir,
        root: std::path::PathBuf,
    }

    impl CanonTestDir {
        fn new() -> Self {
            let inner = tempfile::tempdir().unwrap();
            let root = inner.path().canonicalize().unwrap();
            Self {
                _inner: inner,
                root,
            }
        }

        fn path(&self) -> &std::path::Path {
            &self.root
        }
    }

    /// Hermetic executor: tempdir cwd and sessions dir so nothing ever
    /// reaches the real `~/.kervan`, plus an event tap for assertions.
    fn hermetic_executor() -> (
        TeamExecutor,
        tokio::sync::broadcast::Receiver<TeamEvent>,
        CanonTestDir,
    ) {
        let temp_dir = CanonTestDir::new();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(temp_dir.path().join("sessions"));
        let (tx, rx) = tokio::sync::broadcast::channel(64);
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            temp_dir.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        )
        .with_event_sender(tx);
        (executor, rx, temp_dir)
    }

    fn drain_errors(rx: &mut tokio::sync::broadcast::Receiver<TeamEvent>) -> Vec<String> {
        let mut errors = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let TeamEvent::Error { error, .. } = event {
                errors.push(error);
            }
        }
        errors
    }

    #[test]
    fn guard_records_spend_and_breaches_at_meet_or_exceed() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(0.30),
            max_tokens: Some(1_000),
            max_time_secs: None,
        });
        assert_eq!(guard.breach_reason(0), None, "fresh ledger is under cap");

        guard.record(400, 0.10);
        guard.record(600, 0.20);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 1_000);
        assert_eq!(guard.spend_cents.load(Ordering::Relaxed), 30);

        // Caps bind at meet-or-exceed, matching the deleted snapshot check.
        let reason = guard.breach_reason(0).expect("token cap met");
        assert!(reason.contains("token budget"), "got: {reason}");
    }

    #[test]
    fn guard_pending_tokens_trip_mid_run() {
        // The TurnEnd check passes the calling agent's not-yet-recorded
        // per-turn sums, so a single-agent team trips before its Result.
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: None,
            max_tokens: Some(500),
            max_time_secs: None,
        });
        assert_eq!(guard.breach_reason(400), None);
        let reason = guard.breach_reason(600).expect("pending pushes over");
        assert!(reason.contains("500"), "reason names the cap: {reason}");
    }

    #[test]
    fn guard_zero_cap_trips_immediately() {
        let guard = TeamBudgetGuard::new(&zero_cost_budget());
        let reason = guard.breach_reason(0).expect("zero cap binds at once");
        assert!(reason.contains("cost budget"), "got: {reason}");
    }

    #[test]
    fn guard_without_caps_never_breaches() {
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: None,
            max_tokens: None,
            max_time_secs: Some(60),
        });
        guard.record(1_000_000, 99.0);
        assert_eq!(guard.breach_reason(1_000_000), None);
    }

    #[test]
    fn budget_trip_error_carries_code_spend_and_marks_agent() {
        // The observable contract of the mid-run TurnEnd trip: the shared
        // budget_exceeded code (orchestrators re-dispatch on it) plus the
        // partial spend, which mark_budget_exhausted then surfaces.
        let err = team_budget_trip_error("worker", "team cost budget reached".into(), 12_345, 0.0);
        assert_eq!(err.code, BUDGET_EXCEEDED_CODE);
        assert_eq!(err.agent_id.as_deref(), Some("worker"));
        assert_eq!(err.tokens_used, 12_345);

        let mut agent = SubAgent::new("worker", "Task");
        mark_budget_exhausted(&mut agent, &err);
        assert_eq!(
            agent.metadata.get("budget_exhausted").map(String::as_str),
            Some("true")
        );
        assert_eq!(agent.tokens_used, 12_345);
    }

    #[test]
    fn resolve_team_budget_injects_cost_only_default() {
        let mut team = AgentTeam::new("t", "task");
        resolve_team_budget(&mut team, 10.0);
        let budget = team.budget.expect("default injected");
        assert_eq!(budget.max_cost_usd, Some(10.0));
        assert_eq!(budget.max_tokens, None);
        // No wall-clock surprise: budget-less teams keep their unbounded
        // wall-clock behavior.
        assert_eq!(budget.max_time_secs, None);
    }

    #[test]
    fn resolve_team_budget_never_overrides_explicit_budget() {
        let mut team = AgentTeam::new("t", "task").with_budget(TeamBudget {
            max_cost_usd: None,
            max_tokens: Some(1_000),
            max_time_secs: Some(30),
        });
        resolve_team_budget(&mut team, 10.0);
        let budget = team.budget.expect("kept");
        assert_eq!(budget.max_cost_usd, None, "tokens-only budget untouched");
        assert_eq!(budget.max_tokens, Some(1_000));
        assert_eq!(budget.max_time_secs, Some(30));
    }

    #[test]
    fn executor_default_budget_mirrors_config_default() {
        let executor = make_executor();
        assert_eq!(
            executor.default_team_budget_usd,
            crate::config::TeamsConfig::default().max_total_budget_usd
        );
    }

    #[tokio::test]
    async fn prespawn_budget_skip_parallel_denies_all_agents() {
        let (executor, mut rx, _guard_dir) = hermetic_executor();
        let mut team = executor
            .create_team(
                "Over budget".to_string(),
                TeamConfig {
                    budget: Some(zero_cost_budget()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_parallel_agents(&mut team, 2, "burn tokens")
            .await
            .unwrap();

        let result = executor.execute(team).await;
        assert!(!result.success, "$0.00 cap must deny the run");
        for agent in &result.team.agents {
            assert_eq!(agent.status, SubAgentStatus::Skipped);
            let reason = agent.metadata.get("skip_reason").expect("skip reason");
            assert!(reason.contains("budget"), "got: {reason}");
        }
        let errors = drain_errors(&mut rx);
        assert_eq!(errors.len(), 2, "one denial event per agent: {errors:?}");
        assert!(errors.iter().all(|e| e.contains("budget")));
    }

    #[tokio::test]
    async fn prespawn_budget_skip_sequence_denies_remaining_agents() {
        let (executor, mut rx, _guard_dir) = hermetic_executor();
        let mut team = executor
            .create_team(
                "Over budget".to_string(),
                TeamConfig {
                    mode: TeamMode::Sequence,
                    budget: Some(zero_cost_budget()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_parallel_agents(&mut team, 2, "burn tokens")
            .await
            .unwrap();

        let result = executor.execute(team).await;
        assert!(!result.success);
        for agent in &result.team.agents {
            assert_eq!(agent.status, SubAgentStatus::Skipped);
            let reason = agent.metadata.get("skip_reason").expect("skip reason");
            assert!(reason.contains("budget"), "got: {reason}");
        }
        assert!(
            result.error.unwrap().contains("sequence"),
            "sequence close path surfaced the failure"
        );
        let errors = drain_errors(&mut rx);
        assert_eq!(errors.len(), 2, "{errors:?}");
    }

    #[tokio::test]
    async fn prespawn_budget_skip_dag_denies_wave_and_dependents() {
        let (executor, mut rx, _guard_dir) = hermetic_executor();
        let mut team = executor
            .create_team(
                "Over budget".to_string(),
                TeamConfig {
                    mode: TeamMode::Dag,
                    budget: Some(zero_cost_budget()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("root", "wave zero"))
            .await
            .unwrap();
        executor
            .add_agent(
                &mut team,
                SubAgent::new("leaf", "wave one").with_dependency("root"),
            )
            .await
            .unwrap();

        let result = executor.execute(team).await;
        assert!(!result.success);
        // Wave-zero spawn denied; the dependent is skipped with it, and the
        // scheduler drains instead of stalling (the test finishing proves
        // termination).
        for agent in &result.team.agents {
            assert_eq!(agent.status, SubAgentStatus::Skipped, "{:?}", agent.id);
            let reason = agent.metadata.get("skip_reason").expect("skip reason");
            assert!(reason.contains("budget"), "got: {reason}");
        }
        let errors = drain_errors(&mut rx);
        assert_eq!(errors.len(), 1, "the wave-zero denial: {errors:?}");
    }

    #[test]
    fn record_agent_spend_folds_remote_results_and_error_partials() {
        use crate::engine::team::policy::{AgentResult, AgentUsage};
        let guard = TeamBudgetGuard::new(&TeamBudget {
            max_cost_usd: Some(0.5),
            max_tokens: None,
            max_time_secs: None,
        });

        let ok = Ok(AgentResult::success("remote-1", "done".to_string())
            .with_usage(AgentUsage::new(300, 200))
            .with_cost(0.25));
        record_agent_spend(&guard, &ok);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 500);
        assert_eq!(guard.spend_cents.load(Ordering::Relaxed), 25);

        let err = Err(TeamError::with_agent("aborted", "remote-2", "boom").with_spend(700, 0.5));
        record_agent_spend(&guard, &err);
        assert_eq!(guard.spend_tokens.load(Ordering::Relaxed), 1_200);
        assert_eq!(guard.spend_cents.load(Ordering::Relaxed), 75);
        assert!(guard.breach_reason(0).is_some(), "cap now breached");
    }
}
