//! Core types for the Sub-Agent Team system.
//!
//! This module defines the fundamental types used for managing teams of
//! sub-agents that can execute in parallel, sequential, or DAG mode.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Execution mode for a team of agents.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum TeamMode {
    /// All agents execute simultaneously.
    #[default]
    Parallel,
    /// Agents execute one after another in sequence.
    Sequence,
    /// Agents execute according to a directed acyclic graph (DAG).
    Dag,
}

impl std::fmt::Display for TeamMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parallel => write!(f, "parallel"),
            Self::Sequence => write!(f, "sequence"),
            Self::Dag => write!(f, "dag"),
        }
    }
}

impl std::str::FromStr for TeamMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "parallel" => Ok(Self::Parallel),
            "sequence" | "sequential" => Ok(Self::Sequence),
            "dag" => Ok(Self::Dag),
            _ => Err(format!("Unknown team mode: {}", s)),
        }
    }
}

/// Status of a team execution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum TeamStatus {
    /// Team is created but not yet started.
    #[default]
    Pending,
    /// Team is currently executing.
    Running,
    /// Team completed successfully.
    Completed,
    /// Team execution failed.
    Failed,
    /// Team was aborted by user.
    Aborted,
}

impl std::fmt::Display for TeamStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Running => write!(f, "running"),
            Self::Completed => write!(f, "completed"),
            Self::Failed => write!(f, "failed"),
            Self::Aborted => write!(f, "aborted"),
        }
    }
}

/// Status of an individual sub-agent.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum SubAgentStatus {
    /// Agent is waiting to start.
    #[default]
    Pending,
    /// Agent is currently executing.
    Running,
    /// Agent completed successfully.
    Completed,
    /// Agent execution failed.
    Failed,
    /// Agent was skipped (e.g., in DAG mode when dependency failed).
    Skipped,
}

impl SubAgentStatus {
    /// Terminal statuses are never overwritten by abort/stall cleanup.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Skipped)
    }
}

impl std::fmt::Display for SubAgentStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Running => write!(f, "running"),
            Self::Completed => write!(f, "completed"),
            Self::Failed => write!(f, "failed"),
            Self::Skipped => write!(f, "skipped"),
        }
    }
}

/// A sub-agent within a team.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubAgent {
    /// Unique identifier within the team.
    pub id: String,

    /// Human-readable name or description.
    pub name: String,

    /// The task prompt for this agent to execute.
    pub prompt: String,

    /// Current status of this agent.
    #[serde(default)]
    pub status: SubAgentStatus,

    /// Dependencies in DAG mode (IDs of agents this one depends on).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,

    /// Result from the agent execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,

    /// Error message if the agent failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,

    /// Token usage for this agent.
    #[serde(default)]
    pub tokens_used: u64,

    /// Cost for this agent execution in USD.
    #[serde(default)]
    pub cost_usd: f64,

    /// Additional metadata.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,

    /// First-class unique session identifier: team-{team_id}-{agent_id}
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,

    /// Target output file path to automatically persist the agent's deliverable
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,

    /// Dedicated git worktree directory for isolated execution if worktree isolation is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,

    /// Ephemeral git branch name associated with this agent's worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,

    /// Target node affinity for distributed fleet execution (e.g. node alias or URN).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_affinity: Option<String>,

    /// Hardware/toolchain capability tags required for execution (e.g. ["cuda", "cargo"]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,

    /// When true, allows fallback to local execution if target affinity/capabilities cannot be resolved.
    /// Default is false (fails loudly).
    #[serde(default)]
    pub fallback_local: bool,

    /// Deliverable files (relative paths) the agent declares it will produce;
    /// on remote dispatch they are published into the peer's CAS store and
    /// returned as a {path, urn, sha256} manifest (issue #180). Local runs
    /// ignore the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliverables: Vec<String>,

    /// Files the agent must produce for its run to count as succeeded
    /// (`expects: [files]` in DAG JSON, #1545). After the agent finishes,
    /// every declared path — plus `output_file` when set — must exist as a
    /// non-empty file under the execution directory; a missing or empty
    /// declared output fails the agent instead of reporting success with
    /// no output. Empty (unset = no validation beyond that).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expects: Vec<String>,
}

impl SubAgent {
    /// Create a new sub-agent with the given ID and prompt.
    pub fn new(id: impl Into<String>, prompt: impl Into<String>) -> Self {
        let id = id.into();
        let prompt = prompt.into();
        Self {
            id: id.clone(),
            name: id,
            prompt,
            status: SubAgentStatus::default(),
            dependencies: Vec::new(),
            result: None,
            error: None,
            tokens_used: 0,
            cost_usd: 0.0,
            metadata: HashMap::new(),
            session_id: None,
            output_file: None,
            worktree_path: None,
            worktree_branch: None,
            node_affinity: None,
            required_capabilities: Vec::new(),
            fallback_local: false,
            deliverables: Vec::new(),
            expects: Vec::new(),
        }
    }

    /// Sets the target node affinity for this sub-agent.
    pub fn with_node_affinity(mut self, node_affinity: impl Into<String>) -> Self {
        self.node_affinity = Some(node_affinity.into());
        self
    }

    /// Sets required capability tags for this sub-agent.
    pub fn with_required_capabilities(mut self, caps: Vec<String>) -> Self {
        self.required_capabilities = caps;
        self
    }

    /// Configures whether this sub-agent may fall back to local execution on affinity miss.
    pub fn with_fallback_local(mut self, fallback: bool) -> Self {
        self.fallback_local = fallback;
        self
    }

    /// Set the name for this agent.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Set a custom session ID for this agent.
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    /// Set output file destination for this agent's deliverable.
    pub fn with_output_file(mut self, path: impl Into<String>) -> Self {
        self.output_file = Some(path.into());
        self
    }

    /// Declare files this agent must produce (#1545). A successful run
    /// whose declared files are missing or empty fails the agent.
    pub fn with_expects(mut self, files: Vec<String>) -> Self {
        self.expects = files;
        self
    }

    /// Declared outputs that must exist (non-empty regular files) when the
    /// agent finishes: the `expects` list plus `output_file` when set.
    /// Blank entries are dropped and duplicates removed, order preserved.
    pub fn declared_outputs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |p: &str| {
            let p = p.trim();
            if !p.is_empty() && !out.iter().any(|e| e == p) {
                out.push(p.to_string());
            }
        };
        for p in &self.expects {
            push(p);
        }
        // Blank-after-trim falls through to the next source, matching
        // maybe_persist_agent_artifact (deliverables.rs): a blank
        // `output_file` must not suppress the metadata fallback.
        let fallback = self
            .output_file
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .or_else(|| {
                self.metadata
                    .get("output_file")
                    .map(|s| s.trim())
                    .filter(|p| !p.is_empty())
            })
            .or_else(|| {
                self.metadata
                    .get("artifact_path")
                    .map(|s| s.trim())
                    .filter(|p| !p.is_empty())
            });
        if let Some(p) = fallback {
            push(p);
        }
        out
    }

    /// Validate declared outputs against `base_dir` (the agent's execution
    /// directory). Returns the list of problems — one per missing, empty,
    /// non-file, or escaping declared path — empty when every declared
    /// output exists as a non-empty regular file. Declared paths are
    /// resolved lexically inside `base_dir`; `..`, absolute paths outside
    /// the base, and symlinked parents escaping it never count (#1545).
    pub fn validate_declared_outputs(&self, base_dir: &std::path::Path) -> Vec<String> {
        declared_output_problems(&self.declared_outputs(), base_dir)
    }

    /// Add a dependency for DAG execution.
    pub fn with_dependency(mut self, dep_id: impl Into<String>) -> Self {
        self.dependencies.push(dep_id.into());
        self
    }

    /// Mark this agent as running.
    pub fn start(&mut self) {
        self.status = SubAgentStatus::Running;
    }

    /// Mark this agent as completed with a result.
    pub fn complete(&mut self, result: String, tokens_used: u64, cost_usd: f64) {
        self.status = SubAgentStatus::Completed;
        self.result = Some(result);
        self.tokens_used = tokens_used;
        self.cost_usd = cost_usd;
    }

    /// Mark this agent as failed with an error.
    pub fn fail(&mut self, error: String) {
        self.status = SubAgentStatus::Failed;
        self.error = Some(error);
    }

    /// Mark this agent as skipped.
    pub fn skip(&mut self, reason: String) {
        self.status = SubAgentStatus::Skipped;
        self.metadata.insert("skip_reason".to_string(), reason);
    }

    /// Check if this agent is ready to run (all dependencies satisfied).
    pub fn is_ready(&self, completed: &std::collections::HashSet<&str>) -> bool {
        self.status == SubAgentStatus::Pending
            && self
                .dependencies
                .iter()
                .all(|dep| completed.contains(dep.as_str()))
    }
}

/// Check each declared output path exists as a non-empty regular file under
/// `base_dir`; return one problem string per offending path (#1545).
pub fn declared_output_problems(declared: &[String], base_dir: &std::path::Path) -> Vec<String> {
    let mut problems = Vec::new();
    for rel in declared {
        let candidate = base_dir.join(rel);
        // Lexical containment: reject absolute escapes and `..` climbs
        // without touching the filesystem.
        let normalized = normalize_lexical(&candidate);
        let base_norm = normalize_lexical(base_dir);
        if !normalized.starts_with(&base_norm) {
            problems.push(format!(
                "declared output '{rel}' escapes the work directory"
            ));
            continue;
        }
        match std::fs::metadata(&normalized) {
            Ok(md) if md.is_file() && md.len() > 0 => {
                // A symlinked parent (or the file itself) must not smuggle
                // an outside path past the lexical check above. Fail closed:
                // a canonicalize error (file swapped/unlinked in the
                // metadata→canonicalize window) must never count as satisfied.
                match (
                    std::fs::canonicalize(&normalized),
                    std::fs::canonicalize(base_dir),
                ) {
                    (Ok(canon), Ok(base_canon)) => {
                        if !canon.starts_with(&base_canon) {
                            problems.push(format!(
                                "declared output '{rel}' escapes the work directory"
                            ));
                        }
                    }
                    _ => problems.push(format!(
                        "declared output '{rel}' could not be verified inside the work directory"
                    )),
                }
            }
            Ok(md) if md.is_file() => {
                problems.push(format!("declared output '{rel}' is empty"));
            }
            Ok(_) => {
                problems.push(format!("declared output '{rel}' is not a regular file"));
            }
            Err(_) => {
                problems.push(format!("declared output '{rel}' was not produced"));
            }
        }
    }
    problems
}

/// Lexically normalize a path: resolve `.`/`..` components without I/O.
/// `..` at the root is dropped (POSIX absolute semantics); relative paths
/// keep leading `..` so the containment check still fails closed.
fn normalize_lexical(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, PathBuf};
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !path.is_absolute() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Budget configuration for a team.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamBudget {
    /// Maximum total cost in USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,

    /// Maximum total tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,

    /// Maximum execution time in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_time_secs: Option<u64>,
}

impl Default for TeamBudget {
    fn default() -> Self {
        Self {
            max_cost_usd: None,
            max_tokens: None,
            max_time_secs: Some(600), // 10 minutes default
        }
    }
}

/// Shared state for inter-agent communication.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SharedState {
    /// Key-value store for shared data.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub data: HashMap<String, serde_json::Value>,

    /// Progress reports from agents.
    #[serde(default, skip_serializing_if = "std::collections::VecDeque::is_empty")]
    pub progress: std::collections::VecDeque<ProgressReport>,
}

impl SharedState {
    /// Create a new empty shared state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set a value in the shared state.
    pub fn set(&mut self, key: impl Into<String>, value: serde_json::Value) {
        self.data.insert(key.into(), value);
    }

    /// Get a value from the shared state.
    pub fn get(&self, key: &str) -> Option<&serde_json::Value> {
        self.data.get(key)
    }

    /// Report progress from an agent.
    pub fn report_progress(
        &mut self,
        agent_id: impl Into<String>,
        message: impl Into<String>,
        progress: f64,
    ) {
        const MAX_PROGRESS_REPORTS: usize = 500;
        if self.progress.len() >= MAX_PROGRESS_REPORTS {
            self.progress.pop_front();
        }
        self.progress.push_back(ProgressReport {
            agent_id: agent_id.into(),
            message: message.into(),
            progress,
            timestamp: chrono::Utc::now().to_rfc3339(),
        });
    }
}

/// A progress report from an agent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgressReport {
    /// ID of the agent reporting.
    pub agent_id: String,

    /// Progress message.
    pub message: String,

    /// Progress as a fraction (0.0 to 1.0).
    pub progress: f64,

    /// Timestamp of the report.
    pub timestamp: String,
}

/// A team of sub-agents.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentTeam {
    /// Unique identifier for this team.
    pub id: String,

    /// Human-readable name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// The overall task prompt for the team.
    pub task: String,

    /// Execution mode.
    #[serde(default)]
    pub mode: TeamMode,

    /// Current status.
    #[serde(default)]
    pub status: TeamStatus,

    /// Sub-agents in this team.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<SubAgent>,

    /// Budget constraints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<TeamBudget>,

    /// Shared state for inter-agent communication.
    #[serde(default)]
    pub shared_state: SharedState,

    /// Creation timestamp (ISO 8601).
    pub created_at: String,

    /// Start timestamp (ISO 8601).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,

    /// Completion timestamp (ISO 8601).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,

    /// Total tokens used by all agents.
    #[serde(default)]
    pub total_tokens: u64,

    /// Total cost in USD.
    #[serde(default)]
    pub total_cost_usd: f64,

    /// Working directory for the team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,

    /// Worktree isolation configuration for parallel tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<crate::engine::team::worktree::WorktreeConfig>,

    /// Dispatch-scoped annotations carried through execution (e.g. the
    /// `wake_completion_hook` stashed by TeamTool for the executor's wake
    /// publication).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,

    /// Whether this team's terminal close emits the 24C telemetry rollup line
    /// (`agent = "team-rollup"`). Defaults to `true`; the fixture dispatcher
    /// clears it for its one-agent wrapper teams, whose spend is already on
    /// the feed as `fixture.run.end` plus the agent's own `task.completed`
    /// line.
    ///
    /// Runtime policy, not wire state: skipped in BOTH serde directions, so a
    /// DAG file or an IPC `team` payload cannot silence its own audit line
    /// and snapshots stay byte-identical to before the field existed. The
    /// explicit `default` matters — a bare `skip` would deserialize to
    /// `bool::default() == false`, opting every DAG-loaded team out.
    #[serde(skip_serializing, skip_deserializing, default = "default_true")]
    pub emit_rollup: bool,
}

fn default_true() -> bool {
    true
}

impl AgentTeam {
    /// Create a new team with the given ID and task.
    pub fn new(id: impl Into<String>, task: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            task: task.into(),
            mode: TeamMode::default(),
            status: TeamStatus::default(),
            agents: Vec::new(),
            budget: None,
            shared_state: SharedState::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            total_tokens: 0,
            total_cost_usd: 0.0,
            cwd: None,
            worktree: None,
            metadata: HashMap::new(),
            emit_rollup: true,
        }
    }

    /// Check whether worktree isolation is active for this team.
    pub fn is_worktree_isolated(&self) -> bool {
        self.worktree.as_ref().map(|w| w.enabled).unwrap_or(false)
    }

    /// Configure worktree isolation for this team.
    pub fn with_worktree(mut self, config: crate::engine::team::worktree::WorktreeConfig) -> Self {
        self.worktree = Some(config);
        self
    }

    /// Suppress this team's telemetry rollup line. The per-agent
    /// `task.completed` lines stay on unconditionally; use this for wrapper
    /// teams that are not real orchestration (the fixture dispatcher's
    /// one-agent teams), so a run is not counted twice on the feed.
    pub fn without_rollup(mut self) -> Self {
        self.emit_rollup = false;
        self
    }

    /// Set the team name.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the execution mode.
    pub fn with_mode(mut self, mode: TeamMode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the budget constraints.
    pub fn with_budget(mut self, budget: TeamBudget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Set the working directory.
    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Add a sub-agent to the team, assigning a deterministic session ID if not set.
    ///
    /// Returns an error on a duplicate id. Every downstream lookup is
    /// first-match-wins, so a duplicate would silently drop the second
    /// agent's result, session and worktree — reject it at the source.
    pub fn add_agent(&mut self, mut agent: SubAgent) -> Result<(), String> {
        if self.agents.iter().any(|a| a.id == agent.id) {
            return Err(format!(
                "Duplicate agent id '{}' in team '{}'",
                agent.id, self.id
            ));
        }
        if agent.session_id.is_none() {
            agent.session_id = Some(format!("team-{}-{}", self.id, agent.id));
        }
        self.agents.push(agent);
        Ok(())
    }

    /// Create parallel agents with the same prompt.
    ///
    /// Returns the duplicate-id error instead of panicking (#641): this is a
    /// recoverable validation error and a panic in a `panic = "abort"`
    /// binary takes the daemon down.
    pub fn create_parallel_agents(
        &mut self,
        count: usize,
        prompt_prefix: &str,
    ) -> Result<(), String> {
        for i in 0..count {
            let agent = SubAgent::new(
                format!("agent-{}", i),
                format!("{} (part {})", prompt_prefix, i + 1),
            );
            self.add_agent(agent)?;
        }
        Ok(())
    }

    /// Bind deterministic session IDs (`team-{team_id}-{agent_id}`) to all sub-agents that lack one.
    pub fn bind_agent_sessions(&mut self) {
        for agent in &mut self.agents {
            if agent.session_id.is_none() {
                agent.session_id = Some(format!("team-{}-{}", self.id, agent.id));
            }
        }
    }

    /// Get an agent by ID.
    pub fn get_agent(&self, id: &str) -> Option<&SubAgent> {
        self.agents.iter().find(|a| a.id == id)
    }

    /// Get a mutable agent by ID.
    pub fn get_agent_mut(&mut self, id: &str) -> Option<&mut SubAgent> {
        self.agents.iter_mut().find(|a| a.id == id)
    }

    /// Start the team execution.
    pub fn start(&mut self) {
        self.status = TeamStatus::Running;
        self.started_at = Some(chrono::Utc::now().to_rfc3339());
    }

    /// Reset every run-stamped field so a terminal team can be re-run
    /// fresh (`teamExecute`, #1086): status/timestamps/totals, the shared
    /// inter-agent state a previous run mutated (including the `error` /
    /// `abort_reason` keys `fail`/`abort` stamp), and each agent's result,
    /// usage, session, and worktree stamps. Identity, agent prompts and
    /// dependencies, budget, worktree config, and caller-authored metadata
    /// are preserved.
    pub fn reset_for_rerun(&mut self) {
        self.status = TeamStatus::Pending;
        self.started_at = None;
        self.completed_at = None;
        self.total_tokens = 0;
        self.total_cost_usd = 0.0;
        self.shared_state = SharedState::default();
        for agent in &mut self.agents {
            agent.status = SubAgentStatus::Pending;
            agent.result = None;
            agent.error = None;
            agent.tokens_used = 0;
            agent.cost_usd = 0.0;
            agent.session_id = None;
            agent.worktree_path = None;
            agent.worktree_branch = None;
        }
    }

    /// Complete the team execution.
    pub fn complete(&mut self) {
        self.status = TeamStatus::Completed;
        self.completed_at = Some(chrono::Utc::now().to_rfc3339());
        self.calculate_totals();
    }

    /// Fail the team execution.
    pub fn fail(&mut self, error: impl Into<String>) {
        self.status = TeamStatus::Failed;
        self.completed_at = Some(chrono::Utc::now().to_rfc3339());
        self.shared_state
            .set("error", serde_json::json!(error.into()));
        self.calculate_totals();
    }

    /// Abort the team execution.
    pub fn abort(&mut self, reason: impl Into<String>) {
        self.status = TeamStatus::Aborted;
        self.completed_at = Some(chrono::Utc::now().to_rfc3339());
        self.shared_state
            .set("abort_reason", serde_json::json!(reason.into()));
        self.calculate_totals();
    }

    /// Calculate total tokens and cost from all agents.
    pub fn calculate_totals(&mut self) {
        self.total_tokens = self.agents.iter().map(|a| a.tokens_used).sum();
        self.total_cost_usd = self.agents.iter().map(|a| a.cost_usd).sum();
    }

    /// Get completed agent IDs.
    pub fn completed_agent_ids(&self) -> std::collections::HashSet<&str> {
        self.agents
            .iter()
            .filter(|a| a.status == SubAgentStatus::Completed)
            .map(|a| a.id.as_str())
            .collect()
    }

    /// Get agents that are ready to run (for DAG execution).
    pub fn ready_agents(&self) -> Vec<&SubAgent> {
        let completed = self.completed_agent_ids();
        self.agents
            .iter()
            .filter(|a| a.is_ready(&completed))
            .collect()
    }

    /// Get results from all completed agents.
    pub fn collect_results(&self) -> HashMap<String, String> {
        self.agents
            .iter()
            .filter(|a| a.status == SubAgentStatus::Completed)
            .filter_map(|a| a.result.as_ref().map(|r| (a.id.clone(), r.clone())))
            .collect()
    }

    /// Get a summary of the team status.
    #[allow(clippy::field_reassign_with_default)]
    pub fn summary(&self) -> TeamSummary {
        let mut summary = TeamSummary::default();
        summary.total_agents = self.agents.len();
        for agent in &self.agents {
            match agent.status {
                SubAgentStatus::Pending => summary.pending_count += 1,
                SubAgentStatus::Running => summary.running_count += 1,
                SubAgentStatus::Completed => summary.completed_count += 1,
                SubAgentStatus::Failed => summary.failed_count += 1,
                SubAgentStatus::Skipped => summary.skipped_count += 1,
            }
        }
        summary.total_tokens = self.total_tokens;
        summary.total_cost_usd = self.total_cost_usd;
        summary
    }
}

/// Summary of a team's status.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TeamSummary {
    /// Total number of agents.
    pub total_agents: usize,
    /// Number of pending agents.
    pub pending_count: usize,
    /// Number of running agents.
    pub running_count: usize,
    /// Number of completed agents.
    pub completed_count: usize,
    /// Number of failed agents.
    pub failed_count: usize,
    /// Number of skipped agents.
    pub skipped_count: usize,
    /// Total tokens used.
    pub total_tokens: u64,
    /// Total cost in USD.
    pub total_cost_usd: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn test_team_mode_from_str() {
        assert_eq!(TeamMode::from_str("parallel").unwrap(), TeamMode::Parallel);
        assert_eq!(TeamMode::from_str("sequence").unwrap(), TeamMode::Sequence);
        assert_eq!(
            TeamMode::from_str("sequential").unwrap(),
            TeamMode::Sequence
        );
        assert_eq!(TeamMode::from_str("dag").unwrap(), TeamMode::Dag);
        assert!(TeamMode::from_str("invalid").is_err());
    }

    #[test]
    fn test_team_mode_display() {
        assert_eq!(TeamMode::Parallel.to_string(), "parallel");
        assert_eq!(TeamMode::Sequence.to_string(), "sequence");
        assert_eq!(TeamMode::Dag.to_string(), "dag");
    }

    #[test]
    fn test_team_status_display() {
        assert_eq!(TeamStatus::Pending.to_string(), "pending");
        assert_eq!(TeamStatus::Running.to_string(), "running");
        assert_eq!(TeamStatus::Completed.to_string(), "completed");
        assert_eq!(TeamStatus::Failed.to_string(), "failed");
        assert_eq!(TeamStatus::Aborted.to_string(), "aborted");
    }

    #[test]
    fn test_sub_agent_new() {
        let agent = SubAgent::new("test-agent", "Test prompt");
        assert_eq!(agent.id, "test-agent");
        assert_eq!(agent.prompt, "Test prompt");
        assert_eq!(agent.status, SubAgentStatus::Pending);
        assert!(agent.dependencies.is_empty());
    }

    #[test]
    fn test_sub_agent_lifecycle() {
        let mut agent = SubAgent::new("agent-1", "Do something");

        agent.start();
        assert_eq!(agent.status, SubAgentStatus::Running);

        agent.complete("Result text".to_string(), 100, 0.01);
        assert_eq!(agent.status, SubAgentStatus::Completed);
        assert_eq!(agent.result, Some("Result text".to_string()));
        assert_eq!(agent.tokens_used, 100);
        assert_eq!(agent.cost_usd, 0.01);
    }

    #[test]
    fn test_sub_agent_fail() {
        let mut agent = SubAgent::new("agent-1", "Do something");
        agent.fail("Something went wrong".to_string());
        assert_eq!(agent.status, SubAgentStatus::Failed);
        assert_eq!(agent.error, Some("Something went wrong".to_string()));
    }

    #[test]
    fn test_sub_agent_dependencies() {
        let agent = SubAgent::new("agent-2", "Dependent task").with_dependency("agent-1");
        assert_eq!(agent.dependencies, vec!["agent-1"]);
    }

    #[test]
    fn test_sub_agent_is_ready() {
        let agent = SubAgent::new("agent-2", "Dependent task").with_dependency("agent-1");

        // Not ready if dependency not completed
        let completed: std::collections::HashSet<&str> = std::collections::HashSet::new();
        assert!(!agent.is_ready(&completed));

        // Ready if dependency completed
        let mut completed: std::collections::HashSet<&str> = std::collections::HashSet::new();
        completed.insert("agent-1");
        assert!(agent.is_ready(&completed));
    }

    #[test]
    fn test_agent_team_new() {
        let team = AgentTeam::new("team-123", "Analyze codebase");
        assert_eq!(team.id, "team-123");
        assert_eq!(team.task, "Analyze codebase");
        assert_eq!(team.mode, TeamMode::Parallel);
        assert_eq!(team.status, TeamStatus::Pending);
        assert!(team.agents.is_empty());
    }

    #[test]
    fn team_rollup_is_emitted_unless_opted_out() {
        // Default: every real team accounts for itself on the feed.
        assert!(AgentTeam::new("t", "task").emit_rollup);
        assert!(!AgentTeam::new("t", "task").without_rollup().emit_rollup);
    }

    #[test]
    fn emit_rollup_is_runtime_only_never_on_the_wire() {
        // It is never serialized — not even when false — so snapshots and DAG
        // JSON are byte-identical to before the field existed.
        let off = AgentTeam::new("fixture-x", "task").without_rollup();
        let json = serde_json::to_value(&off).unwrap();
        assert!(json.get("emit_rollup").is_none());
        assert!(serde_json::to_value(AgentTeam::new("t", "task"))
            .unwrap()
            .get("emit_rollup")
            .is_none());
        // And it is never deserialized: an untrusted DAG / IPC payload cannot
        // opt a team out of its own audit line.
        let mut tampered = serde_json::to_value(AgentTeam::new("t", "task")).unwrap();
        tampered
            .as_object_mut()
            .unwrap()
            .insert("emit_rollup".into(), serde_json::json!(false));
        let parsed: AgentTeam = serde_json::from_value(tampered).unwrap();
        assert!(parsed.emit_rollup, "wire input must not silence the rollup");
        // A snapshot written before this field existed still round-trips.
        let legacy: AgentTeam =
            serde_json::from_value(serde_json::to_value(AgentTeam::new("t", "task")).unwrap())
                .unwrap();
        assert!(legacy.emit_rollup);
    }

    #[test]
    fn test_agent_team_with_mode() {
        let team = AgentTeam::new("team-123", "Task").with_mode(TeamMode::Sequence);
        assert_eq!(team.mode, TeamMode::Sequence);
    }

    #[test]
    fn test_agent_team_create_parallel_agents() {
        let mut team = AgentTeam::new("team-1", "Task");
        team.create_parallel_agents(3, "Analyze module").unwrap();

        assert_eq!(team.agents.len(), 3);
        assert_eq!(team.agents[0].id, "agent-0");
        assert_eq!(team.agents[1].id, "agent-1");
        assert_eq!(team.agents[2].id, "agent-2");
    }

    #[test]
    fn test_agent_team_lifecycle() {
        let mut team = AgentTeam::new("team-1", "Task");

        team.start();
        assert_eq!(team.status, TeamStatus::Running);
        assert!(team.started_at.is_some());

        team.complete();
        assert_eq!(team.status, TeamStatus::Completed);
        assert!(team.completed_at.is_some());
    }

    #[test]
    fn test_agent_team_abort() {
        let mut team = AgentTeam::new("team-1", "Task");
        team.start();
        team.abort("User cancelled".to_string());

        assert_eq!(team.status, TeamStatus::Aborted);
    }

    #[test]
    fn test_agent_team_collect_results() {
        let mut team = AgentTeam::new("team-1", "Task");

        let mut agent1 = SubAgent::new("agent-1", "Task 1");
        agent1.complete("Result 1".to_string(), 100, 0.01);
        team.add_agent(agent1).expect("unique agent id");

        let agent2 = SubAgent::new("agent-2", "Task 2");
        team.add_agent(agent2).expect("unique agent id");

        let results = team.collect_results();
        assert_eq!(results.len(), 1);
        assert_eq!(results.get("agent-1"), Some(&"Result 1".to_string()));
    }

    #[test]
    fn test_team_summary() {
        let mut team = AgentTeam::new("team-1", "Task");

        let mut agent1 = SubAgent::new("agent-1", "Task 1");
        agent1.complete("Result".to_string(), 100, 0.01);
        team.add_agent(agent1).expect("unique agent id");

        let mut agent2 = SubAgent::new("agent-2", "Task 2");
        agent2.fail("Error".to_string());
        team.add_agent(agent2).expect("unique agent id");

        let agent3 = SubAgent::new("agent-3", "Task 3");
        team.add_agent(agent3).expect("unique agent id");

        team.calculate_totals();
        let summary = team.summary();

        assert_eq!(summary.total_agents, 3);
        assert_eq!(summary.completed_count, 1);
        assert_eq!(summary.failed_count, 1);
        assert_eq!(summary.pending_count, 1);
        assert_eq!(summary.total_tokens, 100);
        assert_eq!(summary.total_cost_usd, 0.01);
    }

    #[test]
    fn test_shared_state() {
        let mut state = SharedState::new();

        state.set("key1", serde_json::json!("value1"));
        assert_eq!(state.get("key1"), Some(&serde_json::json!("value1")));

        state.report_progress("agent-1", "50% done", 0.5);
        assert_eq!(state.progress.len(), 1);
        assert_eq!(state.progress[0].agent_id, "agent-1");
        assert_eq!(state.progress[0].progress, 0.5);
    }

    #[test]
    fn test_team_json_serialization() {
        let team = AgentTeam::new("team-1", "Test task")
            .with_mode(TeamMode::Parallel)
            .with_name("Test Team");

        let json = serde_json::to_string(&team).expect("Failed to serialize");
        let deserialized: AgentTeam = serde_json::from_str(&json).expect("Failed to deserialize");

        assert_eq!(deserialized.id, "team-1");
        assert_eq!(deserialized.task, "Test task");
        assert_eq!(deserialized.mode, TeamMode::Parallel);
        assert_eq!(deserialized.name, Some("Test Team".to_string()));
    }

    #[test]
    fn test_sub_agent_json_serialization() {
        let agent = SubAgent::new("agent-1", "Test prompt").with_dependency("agent-0");

        let json = serde_json::to_string(&agent).expect("Failed to serialize");
        let deserialized: SubAgent = serde_json::from_str(&json).expect("Failed to deserialize");

        assert_eq!(deserialized.id, "agent-1");
        assert_eq!(deserialized.prompt, "Test prompt");
        assert_eq!(deserialized.dependencies, vec!["agent-0"]);
    }

    #[test]
    fn test_subagent_session_id_assignment() {
        let mut team = AgentTeam::new("alpha", "Collaborative task");
        let agent1 = SubAgent::new("agent-1", "Task 1");
        let agent2 = SubAgent::new("agent-2", "Task 2").with_session_id("custom-session-id");
        team.add_agent(agent1).expect("unique agent id");
        team.add_agent(agent2).expect("unique agent id");

        // agent1 was assigned team-alpha-agent-1 by add_agent
        assert_eq!(
            team.agents[0].session_id,
            Some("team-alpha-agent-1".to_string())
        );
        // agent2 preserved its custom session id
        assert_eq!(
            team.agents[1].session_id,
            Some("custom-session-id".to_string())
        );

        // Also test bind_agent_sessions on an agent with None session_id
        let mut agent3 = SubAgent::new("agent-3", "Task 3");
        agent3.session_id = None;
        team.agents.push(agent3);
        assert_eq!(team.agents[2].session_id, None);

        team.bind_agent_sessions();
        assert_eq!(
            team.agents[2].session_id,
            Some("team-alpha-agent-3".to_string())
        );
    }

    #[test]
    fn test_team_metadata_default_omitted_and_roundtrips() {
        let plain = AgentTeam::new("t", "task");
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("metadata").is_none(), "empty metadata is omitted");

        let mut hooked = AgentTeam::new("t", "task");
        hooked
            .metadata
            .insert("wake_completion_hook".to_string(), "handoff".to_string());
        let json = serde_json::to_value(&hooked).unwrap();
        assert_eq!(json["metadata"]["wake_completion_hook"], "handoff");
        let back: AgentTeam = serde_json::from_value(json).unwrap();
        assert_eq!(
            back.metadata
                .get("wake_completion_hook")
                .map(String::as_str),
            Some("handoff")
        );
    }

    #[test]
    fn test_add_agent_rejects_duplicate_id() {
        let mut team = AgentTeam::new("team-1", "Task");
        team.add_agent(SubAgent::new("worker", "First"))
            .expect("first agent accepted");

        let err = team
            .add_agent(SubAgent::new("worker", "Second"))
            .expect_err("duplicate id must be rejected");
        assert!(err.contains("worker"), "error names the duplicate: {err}");
        assert_eq!(team.agents.len(), 1, "no duplicate agent was appended");

        // A distinct id still succeeds after a rejected duplicate.
        team.add_agent(SubAgent::new("other", "Third"))
            .expect("distinct id accepted");
        assert_eq!(team.agents.len(), 2);
        assert_eq!(
            team.agents[1].session_id.as_deref(),
            Some("team-team-1-other")
        );
    }

    #[test]
    fn test_reset_for_rerun_clears_run_stamped_state() {
        let mut team = AgentTeam::new("team-1", "Task");
        let mut agent = SubAgent::new("worker", "Do work");
        agent.status = SubAgentStatus::Completed;
        agent.result = Some("done".to_string());
        agent.tokens_used = 42;
        agent.cost_usd = 1.5;
        agent.session_id = Some("team-team-1-worker".to_string());
        agent.worktree_path = Some("/tmp/wt".to_string());
        agent.worktree_branch = Some("kervan/team-1-worker".to_string());
        team.agents.push(agent);
        team.metadata
            .insert("caller".to_string(), "keep-me".to_string());
        team.start();
        team.fail("boom");
        assert!(team.shared_state.get("error").is_some());

        team.reset_for_rerun();

        assert_eq!(team.status, TeamStatus::Pending);
        assert!(team.started_at.is_none());
        assert!(team.completed_at.is_none());
        assert_eq!(team.total_tokens, 0);
        assert_eq!(team.total_cost_usd, 0.0);
        assert!(
            team.shared_state.get("error").is_none(),
            "run-mutated shared state must not leak into the re-run"
        );
        assert!(team.shared_state.data.is_empty());
        let agent = &team.agents[0];
        assert_eq!(agent.status, SubAgentStatus::Pending);
        assert!(agent.result.is_none());
        assert_eq!(agent.tokens_used, 0);
        assert_eq!(agent.cost_usd, 0.0);
        assert!(agent.session_id.is_none());
        assert!(agent.worktree_path.is_none());
        assert!(agent.worktree_branch.is_none());
        // Caller-authored identity/metadata survive the reset.
        assert_eq!(
            team.metadata.get("caller").map(String::as_str),
            Some("keep-me")
        );
        assert_eq!(agent.prompt, "Do work");
    }

    #[test]
    fn expects_declared_outputs_and_validation() {
        // #1545: expects + output_file are the declared outputs; blank and
        // duplicate entries collapse.
        let agent = SubAgent::new("a", "p")
            .with_expects(vec![
                " out/a.md ".to_string(),
                "out/b.md".to_string(),
                " ".to_string(),
            ])
            .with_output_file("out/a.md");
        assert_eq!(agent.declared_outputs(), vec!["out/a.md", "out/b.md"]);

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        std::fs::write(dir.path().join("out/a.md"), "report").unwrap();
        let problems = agent.validate_declared_outputs(dir.path());
        assert_eq!(problems.len(), 1, "missing b.md: {problems:?}");
        assert!(problems[0].contains("out/b.md"), "{problems:?}");

        std::fs::write(dir.path().join("out/b.md"), "").unwrap();
        let problems = agent.validate_declared_outputs(dir.path());
        assert_eq!(problems.len(), 1, "empty b.md: {problems:?}");
        assert!(problems[0].contains("empty"), "{problems:?}");

        std::fs::write(dir.path().join("out/b.md"), "x").unwrap();
        assert!(agent.validate_declared_outputs(dir.path()).is_empty());

        // A `..` escape never counts even when the outside file exists.
        // Hermetic: the outside file lives in its own tempdir sibling of
        // `dir`, never a fixed name in the shared parent of the tempdir.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("outside.txt"), "x").unwrap();
        let esc = SubAgent::new("e", "p").with_expects(vec!["../outside.txt".to_string()]);
        let problems = esc.validate_declared_outputs(dir.path());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("escapes"), "{problems:?}");

        // Absolute path inside the base counts; absolute outside does not.
        let abs_inside = SubAgent::new("a", "p").with_expects(vec![dir
            .path()
            .join("out/a.md")
            .to_string_lossy()
            .into_owned()]);
        assert!(abs_inside.validate_declared_outputs(dir.path()).is_empty());
        let abs_outside = SubAgent::new("a", "p").with_expects(vec![outside
            .path()
            .join("outside.txt")
            .to_string_lossy()
            .into_owned()]);
        let problems = abs_outside.validate_declared_outputs(dir.path());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("escapes"), "{problems:?}");

        // A directory never satisfies a declared output.
        let dir_agent = SubAgent::new("d", "p").with_expects(vec!["out".to_string()]);
        let problems = dir_agent.validate_declared_outputs(dir.path());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("not a regular file"), "{problems:?}");

        // Symlink escape: a declared path whose canonical target leaves the
        // base must not count, even though the lexical path is inside.
        #[cfg(unix)]
        {
            let link_agent = SubAgent::new("l", "p").with_expects(vec!["out/link.md".to_string()]);
            std::os::unix::fs::symlink(
                outside.path().join("outside.txt"),
                dir.path().join("out/link.md"),
            )
            .unwrap();
            let problems = link_agent.validate_declared_outputs(dir.path());
            assert_eq!(problems.len(), 1, "symlink escape: {problems:?}");
            assert!(problems[0].contains("escapes"), "{problems:?}");
        }

        // Blank `output_file` falls through to the metadata fallback,
        // mirroring maybe_persist_agent_artifact (deliverables.rs).
        let mut blank = SubAgent::new("b", "p").with_output_file(" ");
        blank
            .metadata
            .insert("output_file".to_string(), "out/a.md".to_string());
        assert_eq!(blank.declared_outputs(), vec!["out/a.md"]);
        assert!(blank.validate_declared_outputs(dir.path()).is_empty());

        // No declared outputs -> no validation problems.
        let bare = SubAgent::new("bare", "p");
        assert!(bare.validate_declared_outputs(dir.path()).is_empty());
    }

    #[test]
    fn expects_round_trips_through_serde() {
        let agent = SubAgent::new("a", "p").with_expects(vec!["out/a.md".to_string()]);
        let json = serde_json::to_string(&agent).unwrap();
        assert!(json.contains("\"expects\":[\"out/a.md\"]"), "{json}");
        let back: SubAgent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.expects, vec!["out/a.md"]);

        // Old DAG JSON without the field still parses (default empty).
        let old: SubAgent = serde_json::from_str(r#"{"id":"a","name":"a","prompt":"p"}"#).unwrap();
        assert!(old.expects.is_empty());
        assert!(!serde_json::to_string(&old).unwrap().contains("expects"));
    }

    #[test]
    fn test_sub_agent_status_is_terminal() {
        assert!(!SubAgentStatus::Pending.is_terminal());
        assert!(!SubAgentStatus::Running.is_terminal());
        assert!(SubAgentStatus::Completed.is_terminal());
        assert!(SubAgentStatus::Failed.is_terminal());
        assert!(SubAgentStatus::Skipped.is_terminal());
    }
}
