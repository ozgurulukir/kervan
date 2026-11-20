// Configuration file loading and management for Kervan
//
// Config file path: ~/.kervan/config.json

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

struct RedactedSecret<'a>(&'a Option<String>);

impl fmt::Debug for RedactedSecret<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(_) => f.write_str("Some(\"[REDACTED_SECRET]\")"),
            None => f.write_str("None"),
        }
    }
}

/// Default model name.
fn default_model() -> String {
    "claude-sonnet-4-20250514".to_string()
}

/// Default max retries per model.
fn default_max_retries() -> u32 {
    2
}

/// Default model context window size in tokens (Claude default).
fn default_context_window() -> u64 {
    200_000
}

/// Default ratio of context window at which to auto-compact.
fn default_compact_threshold() -> f64 {
    0.7
}

/// Default per-request output token cap sent to the model API.
fn default_max_tokens() -> u32 {
    16_384
}

/// Default hard ceiling for a single Bash invocation, in milliseconds.
/// Sized for release builds and full test suites, not just quick commands;
/// the per-call default stays 120s unless the model asks for more.
const fn default_bash_max_timeout_ms() -> u64 {
    600_000
}

/// Default cap on how many concurrency-safe tools run in parallel.
const fn default_max_parallel_tools() -> usize {
    8
}

/// Default minimum age (seconds) a tool result must reach before
/// micro-compact may replace it with a placeholder (24 hours).
fn default_micro_compact_min_age_secs() -> u64 {
    86_400
}

/// Default minimum serialized size (chars) a tool result must exceed before
/// micro-compact may replace it with a placeholder (8 KB).
fn default_micro_compact_min_chars() -> usize {
    8_192
}

/// MCP client is on by default; `false` skips discovery and connection.
fn default_mcp_enabled() -> bool {
    true
}

/// Per-handshake-RPC budget (initialize / tools/list page) in seconds.
fn default_mcp_startup_timeout_secs() -> u64 {
    10
}

/// Per tools/call budget in seconds (matches the Bash ceiling so "a long
/// tool call" has one uniform limit).
fn default_mcp_call_timeout_secs() -> u64 {
    300
}

/// Reconnect attempts after which a previously-ready MCP slot gives up.
fn default_mcp_max_restarts() -> u32 {
    10
}

/// MCP tools register as deferred stubs (placeholder schema) until the model
/// invokes them or surfaces them via tool search; then the full schema rides
/// every request for the rest of the query.
fn default_mcp_deferred_tools() -> bool {
    true
}

// ─── ModelProfile ───────────────────────────────────────────────────────────

/// Per-million-token unit prices (USD) for one model profile. When absent,
/// no cost is calculated for the model (silently, by design).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelUnitPrice {
    /// USD per million input tokens.
    pub input: f64,
    /// USD per million output tokens.
    pub output: f64,
    /// USD per million cache-read tokens (default 0.0).
    #[serde(default)]
    pub cache_read: Option<f64>,
    /// USD per million cache-write tokens (defaults to `input` when absent).
    #[serde(default)]
    pub cache_write: Option<f64>,
}

/// A model configuration profile with its own API credentials and window.
/// Each profile can independently specify api_type, api_key, base_url, etc.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelProfile {
    /// Model name (e.g., "glm-5.2", "deepseek-chat").
    pub model: String,
    /// API protocol: "anthropic" or "openai".
    pub api_type: String,
    /// API key (plaintext; will migrate to keychain later).
    #[serde(default)]
    pub api_key: Option<String>,
    /// Base URL (e.g., "https://open.bigmodel.cn/api/anthropic").
    #[serde(default)]
    pub base_url: Option<String>,
    /// Optional per-million-token unit prices (USD) for cost accounting.
    #[serde(default)]
    pub unit_price: Option<ModelUnitPrice>,
    /// Context window in tokens.
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    /// Auto-compact threshold ratio (0.0-1.0).
    #[serde(default = "default_compact_threshold")]
    pub auto_compact_threshold_ratio: f64,
    /// Max retries before falling back to next profile.
    #[serde(default = "default_max_retries")]
    pub max_retries_per_model: u32,
}

impl fmt::Debug for ModelProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelProfile")
            .field("model", &self.model)
            .field("api_type", &self.api_type)
            .field("api_key", &RedactedSecret(&self.api_key))
            .field("base_url", &self.base_url)
            .field("unit_price", &self.unit_price)
            .field("context_window", &self.context_window)
            .field(
                "auto_compact_threshold_ratio",
                &self.auto_compact_threshold_ratio,
            )
            .field("max_retries_per_model", &self.max_retries_per_model)
            .finish()
    }
}

/// Kervan configuration loaded from ~/.kervan/config.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct KervanConfig {
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub fallback_models: Vec<String>,
    #[serde(default = "default_max_retries")]
    pub max_retries_per_model: u32,
    /// API type: "anthropic" (default) or "openai"
    #[serde(default = "default_api_type")]
    pub api_type: String,
    /// OpenAI-compatible API base URL (used when api_type is "openai")
    #[serde(default)]
    pub openai_base_url: Option<String>,
    /// Model context window size in tokens (e.g. 200_000 for Claude, 128_000 for GPT-4).
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    /// Auto-compact threshold as fraction of context_window (e.g. 0.7 = 70%).
    #[serde(default = "default_compact_threshold")]
    pub auto_compact_threshold_ratio: f64,
    /// Maximum chars before tool output is persisted to disk (default 200_000).
    #[serde(default = "default_tool_output_threshold_chars")]
    pub tool_output_threshold_chars: usize,
    /// Hard cap on agent turns per query. None (default) = unbounded — the
    /// loop runs until the model stops issuing tool calls. Headless engines
    /// set their own tighter limits regardless of this knob.
    #[serde(default)]
    pub max_turns: Option<u32>,
    /// Per-query cost ceiling in USD. When the accumulated cost of the
    /// current query reaches it, the model gets one grace call to produce
    /// its final answer and is then stopped with a `budget_exceeded` error.
    /// None (default) = no cost limit.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// Output token cap sent with every model request (default 16_384).
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Hard ceiling for a single Bash invocation in milliseconds; a tool-call
    /// `timeout` above it is clamped down (default 600_000).
    #[serde(default = "default_bash_max_timeout_ms")]
    pub bash_max_timeout_ms: u64,
    /// Extra environment variable names to pass through to Bash children on
    /// top of the built-in allowlist (issue #443-B). A Bash child's environment
    /// is rebuilt from an allowlist, so a variable that is neither built in nor
    /// named here is *not* inherited — that is the point: a denylist can never
    /// name every credential.
    #[serde(default)]
    pub bash_env_allowlist: Vec<String>,
    /// Maximum number of concurrency-safe tools executed in parallel per
    /// turn; excess requests queue on a semaphore (default 8).
    #[serde(default = "default_max_parallel_tools")]
    pub max_parallel_tools: usize,
    /// Micro-compact: a tool result older than this many seconds may be
    /// replaced with a placeholder before each API call (default 86_400 = 24h).
    #[serde(default = "default_micro_compact_min_age_secs")]
    pub micro_compact_min_age_secs: u64,
    /// Micro-compact: only tool results serialized larger than this many
    /// chars are eligible for placeholder replacement (default 8192 = 8KB).
    #[serde(default = "default_micro_compact_min_chars")]
    pub micro_compact_min_chars: usize,
    /// Master switch for telemetry recording. When false, the daemon drops
    /// turn/session events instead of writing them to ~/.kervan/telemetry.db.
    /// Toggled at runtime via the `telemetry.setEnabled` RPC (/telemetry on|off)
    /// and persisted back to this field.
    #[serde(default = "default_telemetry_enabled")]
    pub telemetry_enabled: bool,
    /// MCP client master switch. When false, configured MCP servers are not
    /// connected and their tools are not registered (default true).
    #[serde(default = "default_mcp_enabled")]
    pub mcp_enabled: bool,
    /// Seconds budgeted to each MCP handshake RPC (initialize, tools/list
    /// page); a hung server cannot stall boot beyond a bounded multiple of
    /// this (default 10).
    #[serde(default = "default_mcp_startup_timeout_secs")]
    pub mcp_startup_timeout_secs: u64,
    /// Seconds budgeted to a single MCP tools/call (default 300).
    #[serde(default = "default_mcp_call_timeout_secs")]
    pub mcp_call_timeout_secs: u64,
    /// Reconnect attempts for a crashed MCP server process before the slot
    /// gives up and its tools permanently return errors until restart
    /// (default 10; backoff is exponential 1s→60s).
    #[serde(default = "default_mcp_max_restarts")]
    pub mcp_max_restarts: u32,
    /// Register MCP tools as deferred stubs (tiny placeholder schema) that
    /// expand to the full schema for the rest of a query once the model
    /// calls the tool or finds it via tool search. Keeps the cached prompt
    /// prefix small and makes catalog refreshes cheap (default true).
    #[serde(default = "default_mcp_deferred_tools")]
    pub mcp_deferred_tools: bool,
    /// Start MCP servers discovered from the WORKING DIRECTORY
    /// (#458): `<cwd>/.kervan/mcp.json`, `<cwd>/.kervan/plugins/*/mcp.json`
    /// and the local (gitignored) variant execute their configured commands
    /// with operator privileges on boot. Default false — deny by default,
    /// the same posture project-scope skills get from the trust gate. A
    /// workspace becomes eligible when the operator sets this true in the
    /// GLOBAL config, or when the workspace trust gate explicitly trusts
    /// the workspace. Global-config-only — deliberately absent from
    /// PROJECT_OVERRIDABLE_KEYS so a repo-local config cannot authorize
    /// its own code.
    #[serde(default)]
    pub mcp_allow_project_scope: bool,

    // === New: Named model profiles (P1-1) ===
    /// Named model profiles (new format). Each profile has its own api_type,
    /// api_key, base_url, context_window, etc.
    #[serde(default)]
    pub model_profiles: HashMap<String, ModelProfile>,
    /// Primary profile name (if using profiles format).
    #[serde(default)]
    pub primary_profile: Option<String>,
    /// Fallback profile names (if using profiles format).
    #[serde(default)]
    pub fallback_profiles: Vec<String>,
    /// Multi-agent teams and DAG orchestration configuration.
    #[serde(default)]
    pub teams: TeamsConfig,
    /// Deterministic fixture loop configuration (Plan 24D).
    #[serde(default)]
    pub fixtures: FixturesConfig,
    /// Ecosystem catalog and deliverable concurrency configuration.
    #[serde(default)]
    pub catalog: CatalogConfig,
    /// Event-driven wake-up configuration (subscriptions, guardrails,
    /// optional webhook listener).
    #[serde(default)]
    pub wake: WakeConfig,
    /// Gateway configurations for external chat platforms.
    #[serde(default)]
    pub gateways: GatewaysConfig,
    /// Telegram gateway configuration (flat format alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram: Option<TelegramConfig>,
    /// Feishu gateway configuration (flat format alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu: Option<FeishuConfig>,
    /// WhatsApp gateway configuration (flat format alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whatsapp: Option<WhatsAppConfig>,
    /// Web gateway configuration (flat format alias).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<WebConfig>,
    /// Search engine configuration (Brave Search credentials and timeouts).
    #[serde(default)]
    pub search: SearchConfig,
    /// Image model configuration (CogView/DALL-E credentials, model and timeouts).
    #[serde(default)]
    pub image: ImageConfig,
    /// Outbound network and proxy configuration.
    #[serde(default)]
    pub network: NetworkConfig,
    /// Permissions and access control context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<crate::permissions::manager::ToolPermissionContext>,
    /// Long-term memory importance decay and prompt injection budget.
    #[serde(default)]
    pub memory: crate::engine::memory::DecayConfig,
    /// Distributed Fleet Mesh configuration (Plan 23A).
    #[serde(default)]
    pub mesh: MeshConfig,
    /// Workspace trust gate and trusted-workspace registry (shadow mode by
    /// default: the gate records untrusted workspaces on the event feed but
    /// never blocks). Global-config-only — not in PROJECT_OVERRIDABLE_KEYS,
    /// so a repo-local config cannot grant trust to itself.
    #[serde(default)]
    pub trust_gate: crate::engine::trust::TrustGateConfig,

    /// Preserve unknown fields for forward compatibility.
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

fn default_true() -> bool {
    true
}

fn default_teams_max_subagents() -> usize {
    8
}

fn default_teams_max_budget() -> f64 {
    // Must exceed max_subagents_per_team × max_cost_per_agent (8 × $1) or the
    // team-total cap — not the per-agent cap — becomes the binding constraint
    // on a fully-staffed team.
    10.0
}

fn default_teams_turn_limit() -> u32 {
    // Delegates to the one shared constant (TeamPolicy serde default + the
    // executor's no-policy fallback) so the config baseline cannot drift
    // from what an agent actually runs with; the cost cap and wall-clock
    // timeout stay the real safety bounds.
    crate::engine::team::policy::default_max_turns()
}

fn default_teams_max_cost_per_agent() -> Option<f64> {
    crate::engine::team::policy::default_max_cost_per_agent()
}

fn default_teams_agent_timeout_secs() -> u64 {
    crate::engine::team::policy::default_timeout_secs()
}

/// Git author configuration for worktree operations.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitAuthorConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// Strategy for merging worktree task branches back into the working branch.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GitMergeStrategy {
    /// Commit: normal merge (fast-forward if possible, otherwise creates merge commit).
    #[default]
    Commit,
    /// Squash: stages all changes into working tree without committing, giving the user staging ownership.
    Squash,
}

/// How team sub-agents may use non-read-only tools. Read at daemon startup
/// only — changing it requires a restart.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TeamToolPermissions {
    /// Mutating tools fail closed: sub-agents run in direct execution mode
    /// where every permission Ask is an automatic deny. Read-only tools
    /// (and any tool the agent's own checks allow) still work.
    #[default]
    ReadOnly,
    /// Sub-agents resolve tool calls against the daemon's live permission
    /// state — `permissions.always_allow_rules` / `always_deny_rules` and
    /// the granted search/write directories, including grants made
    /// mid-session. Calls not covered by any rule fail closed immediately
    /// (sub-agents cannot prompt a human).
    Inherit,
    /// Sub-agents run with bypass semantics: everything not matched by a
    /// deny rule is allowed. `always_ask` rules are not consulted. The
    /// out-of-cwd write boundary (granted write dirs) still applies at the
    /// tools' own validators. The snapshot is taken at daemon startup.
    Bypass,
}

/// Fixture loop configuration (Plan 24D).
///
/// Fixtures are the deterministic curation layer: the system decides WHO
/// sees WHAT WHEN (schedules, triggers, toolbelts, budgets); the LLM only
/// decides what a rendered fixture means and what to do about it.
#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FixturesConfig {
    /// Master switch for the fixture loop. Default `false` (24D D1a): the
    /// loop stays off until the renderer/injector pilots land.
    #[serde(default)]
    pub enabled: bool,
    /// Optional override for the fixture directory. Default: `<kervan_home>/_fixture/`
    /// (see `crate::engine::fixture::default_fixture_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

/// Teams and multi-agent DAG configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TeamsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_teams_max_subagents")]
    pub max_subagents_per_team: usize,
    #[serde(default = "default_teams_max_budget")]
    pub max_total_budget_usd: f64,
    #[serde(default = "default_teams_turn_limit")]
    pub default_turn_limit: u32,
    /// Maximum tokens per sub-agent. `None` disables the per-agent token
    /// cap — turns, cost and the wall-clock timeout still bound execution.
    /// 50k-token caps kill tool-heavy agents mid-recon before they produce
    /// any work, so the default is no token cap. A TeamTool `policy` input
    /// or per-agent `max_tokens` can set a tighter limit per call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens_per_agent: Option<u64>,
    /// Maximum cost per sub-agent in USD. `None` disables the per-agent cost cap.
    #[serde(default = "default_teams_max_cost_per_agent")]
    pub max_cost_per_agent: Option<f64>,
    /// Wall-clock timeout per sub-agent in seconds. Must leave room for
    /// test suites and builds, not just single tool calls.
    #[serde(default = "default_teams_agent_timeout_secs")]
    pub agent_timeout_secs: u64,
    /// Hard ceiling on total wall-clock duration for a team execution in seconds.
    /// Distinct from per-agent `agent_timeout_secs`.
    #[serde(
        default = "default_teams_max_team_duration_secs",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_team_duration_secs: Option<u64>,
    #[serde(default)]
    pub step_by_step_default: bool,
    #[serde(default)]
    pub isolate_worktrees: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author: Option<GitAuthorConfig>,
    #[serde(default)]
    pub git_merge_strategy: GitMergeStrategy,
    /// Permission policy for team sub-agents' tool calls (see [`TeamToolPermissions`]).
    #[serde(default)]
    pub tool_permissions: TeamToolPermissions,
    /// Lean sub-agent context (default true): team sub-agents receive a
    /// names-only skill list + user profile append prompt instead of the
    /// main agent's full inherited prompt, which also carries the
    /// team-orchestration guidance sub-agents can never use (they cannot
    /// delegate). `false` restores exact full prompt inheritance.
    #[serde(default = "default_true")]
    pub lean_subagent_context: bool,
    /// Telemetry emit (default true, 24C): gates the ONE team-rollup
    /// `task.completed` line emitted per team execution onto the fleet
    /// event feed. The per-agent 24A feed events stay unconditionally on —
    /// this knob only silences the telemetry-enriched rollup emit.
    #[serde(default = "default_true")]
    pub telemetry_emit: bool,
    /// Maximum characters of any single upstream agent result injected into a
    /// downstream agent prompt. Bounds context growth and fences inter-agent
    /// prompt injection. Global-only: a repo-local config cannot weaken it.
    #[serde(default = "default_teams_max_upstream_chars")]
    pub max_upstream_chars: usize,
}

fn default_teams_max_team_duration_secs() -> Option<u64> {
    Some(1800)
}

fn default_teams_max_upstream_chars() -> usize {
    8000
}

impl Default for TeamsConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            max_subagents_per_team: default_teams_max_subagents(),
            max_total_budget_usd: default_teams_max_budget(),
            default_turn_limit: default_teams_turn_limit(),
            max_tokens_per_agent: None,
            max_cost_per_agent: default_teams_max_cost_per_agent(),
            agent_timeout_secs: default_teams_agent_timeout_secs(),
            max_team_duration_secs: default_teams_max_team_duration_secs(),
            step_by_step_default: false,
            isolate_worktrees: false,
            git_author: None,
            git_merge_strategy: GitMergeStrategy::default(),
            tool_permissions: TeamToolPermissions::ReadOnly,
            lean_subagent_context: default_true(),
            telemetry_emit: default_true(),
            max_upstream_chars: default_teams_max_upstream_chars(),
        }
    }
}

fn default_catalog_debounce_ms() -> u64 {
    300
}

fn default_catalog_max_lag() -> usize {
    10_000
}

fn default_catalog_search_max_doc_bytes() -> usize {
    65_536
}

/// Hybrid semantic search configuration for catalog deliverables (Plan 21).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogSearchConfig {
    /// Master switch for hybrid semantic deliverable search (default: false).
    #[serde(default)]
    pub enabled: bool,
    /// Embedding provider: e.g. "openai" or "local".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Maximum document bytes indexed per deliverable excerpt (default: 65_536 = 64KB).
    #[serde(
        default = "default_catalog_search_max_doc_bytes",
        alias = "maxDocBytes"
    )]
    pub max_doc_bytes: usize,
}

impl Default for CatalogSearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: None,
            max_doc_bytes: default_catalog_search_max_doc_bytes(),
        }
    }
}

/// Catalog and deliverable concurrency configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CatalogConfig {
    #[serde(default)]
    pub conflict_policy: crate::engine::catalog::ConflictPolicy,
    /// Whether the daemon uses reactive filesystem watching for catalog freshness (default true).
    #[serde(default = "default_catalog_reactive")]
    pub reactive: bool,
    /// Debounce interval in milliseconds for filesystem watcher invalidation bursts (default 300).
    #[serde(default = "default_catalog_debounce_ms", alias = "debounceMs")]
    pub debounce_ms: u64,
    /// Maximum event lag buffer before subscriber drops to degraded catch-up mode (default 10_000).
    #[serde(default = "default_catalog_max_lag", alias = "maxLag")]
    pub max_lag: usize,
    /// Hybrid semantic search settings for deliverables (Plan 21).
    #[serde(default)]
    pub search: CatalogSearchConfig,
    /// Fleet exposure of this workspace's catalog entries (#208 W7):
    /// `"origin-tagged"` (default, visible-with-origin to paired peers) or
    /// `"local-only"` (entries never leave this node). The per-workspace
    /// override may only OPT OUT (`local-only`) — an untrusted repo-local
    /// config can hide a workspace, never expose one.
    #[serde(default)]
    pub fleet_visibility: crate::engine::catalog::store::FleetVisibility,
}

pub fn default_catalog_reactive() -> bool {
    true
}

impl Default for CatalogConfig {
    fn default() -> Self {
        Self {
            conflict_policy: crate::engine::catalog::ConflictPolicy::default(),
            reactive: true,
            debounce_ms: default_catalog_debounce_ms(),
            max_lag: default_catalog_max_lag(),
            search: CatalogSearchConfig::default(),
            fleet_visibility: crate::engine::catalog::store::FleetVisibility::default(),
        }
    }
}

fn default_wake_max_turns() -> u32 {
    // Same room as cron jobs: a woken session must read the event, run
    // tools, and write its result unattended.
    30
}

fn default_wake_max_cost_usd() -> f64 {
    // Matches the cron per-run ceiling; every wake is an unattended run.
    1.0
}

pub const fn default_wake_max_concurrent() -> usize {
    2
}

fn default_wake_min_interval_secs() -> u64 {
    // Per-subscription default rate limit — chatty event sources must not
    // spawn a session per event.
    60
}

pub const fn default_wake_max_payload_chars() -> usize {
    4_000
}

pub const fn default_wake_history_limit() -> usize {
    50
}

/// Event-driven wake-up configuration. Subscriptions persist in
/// ~/.kervan/wake.json; this section tunes the guardrails and the optional
/// webhook listener. The webhook token never lives here — it is read from
/// the `KERVAN_WAKE_WEBHOOK_TOKEN` environment variable only.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WakeConfig {
    /// Master switch. When false, matched events never spawn sessions.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Turn budget per woken session (mirrors the cron scheduler).
    #[serde(default = "default_wake_max_turns")]
    pub max_turns: u32,
    /// Per-wake cost ceiling in USD.
    #[serde(default = "default_wake_max_cost_usd")]
    pub max_cost_usd: f64,
    /// Daemon-wide cap on concurrently running wake sessions; excess events
    /// are skipped (and recorded) instead of queued.
    #[serde(default = "default_wake_max_concurrent")]
    pub max_concurrent: usize,
    /// Rate limit applied to subscriptions that do not set their own
    /// min_interval_secs (0 = no default rate limit).
    #[serde(default = "default_wake_min_interval_secs")]
    pub default_min_interval_secs: u64,
    /// Event payload characters injected into the wake prompt after truncation.
    #[serde(default = "default_wake_max_payload_chars")]
    pub max_payload_chars: usize,
    /// Wake history rows kept for the status surface.
    #[serde(default = "default_wake_history_limit")]
    pub history_limit: usize,
    /// Webhook listener bind address, e.g. "127.0.0.1:8199". None (default)
    /// = no listener. Bind to loopback unless a gateway fronts the port;
    /// requests are rejected unless `KERVAN_WAKE_WEBHOOK_TOKEN` is set and
    /// presented by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_bind: Option<String>,
}

impl Default for WakeConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            max_turns: default_wake_max_turns(),
            max_cost_usd: default_wake_max_cost_usd(),
            max_concurrent: default_wake_max_concurrent(),
            default_min_interval_secs: default_wake_min_interval_secs(),
            max_payload_chars: default_wake_max_payload_chars(),
            history_limit: default_wake_history_limit(),
            webhook_bind: None,
        }
    }
}

/// Gateway configurations for external chat platforms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct GatewaysConfig {
    #[serde(default)]
    pub telegram: TelegramConfig,
    #[serde(default)]
    pub feishu: FeishuConfig,
    #[serde(default)]
    pub whatsapp: WhatsAppConfig,
    #[serde(default)]
    pub web: WebConfig,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TelegramConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Renamed to the camelCase spelling the TS gateway loader reads
    /// (ts-ipc/config.ts); the snake_case spelling stays as an alias so
    /// older config files still load, while daemon-side load->mutate->save
    /// rewrites keep the key in the gateway-consumed form.
    #[serde(default, rename = "allowedChatIds", alias = "allowed_chat_ids")]
    pub allowed_chat_ids: Vec<i64>,
    #[serde(
        default,
        alias = "thinkingPreviewChars",
        skip_serializing_if = "Option::is_none"
    )]
    pub thinking_preview_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, alias = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional egress proxy URL (http/https/socks5) for the Telegram gateway.
    /// Mirrors `WhatsAppConfig::proxy`; the daemon itself never dials Telegram,
    /// but config round-trips must preserve the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Operator chat for the gateway's mailbox-escalation pushes (issue #159).
    /// The TS gateway reads the camelCase key, so the field renames to it —
    /// not merely aliases — keeping the load→mutate→save rewrites (permission
    /// persist, telemetry toggle, system config set) preserving the knob in
    /// the spelling the gateway consumes (same preservation contract as
    /// `proxy`, which needs no rename because its name is case-neutral).
    #[serde(
        default,
        rename = "escalationChatId",
        alias = "escalation_chat_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub escalation_chat_id: Option<i64>,
}

impl fmt::Debug for TelegramConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramConfig")
            .field("token", &RedactedSecret(&self.token))
            .field("allowed_chat_ids", &self.allowed_chat_ids)
            .field("thinking_preview_chars", &self.thinking_preview_chars)
            .field("cwd", &self.cwd)
            .field("session_id", &self.session_id)
            .field("proxy", &self.proxy)
            .field("escalation_chat_id", &self.escalation_chat_id)
            .finish()
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeishuConfig {
    /// Gateway-facing fields rename to the camelCase spellings the TS
    /// gateway loader reads (ts-ipc/config.ts); snake_case stays as an
    /// alias so older config files still load, while daemon-side
    /// load->mutate->save rewrites keep the keys gateway-consumed.
    #[serde(
        default,
        rename = "appId",
        alias = "app_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_id: Option<String>,
    #[serde(
        default,
        rename = "appSecret",
        alias = "app_secret",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_secret: Option<String>,
    #[serde(default, rename = "allowedChatIds", alias = "allowed_chat_ids")]
    pub allowed_chat_ids: Vec<String>,
    /// Operator sender allowlist. Empty/None keeps the legacy "allow all"
    /// behavior; a configured non-empty list is enforced by the gateway.
    #[serde(
        default,
        rename = "allowedUserIds",
        alias = "allowed_user_ids",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_user_ids: Option<Vec<String>>,
    #[serde(default, alias = "botOpenId", skip_serializing_if = "Option::is_none")]
    pub bot_open_id: Option<String>,
}

impl fmt::Debug for FeishuConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FeishuConfig")
            .field("app_id", &self.app_id)
            .field("app_secret", &RedactedSecret(&self.app_secret))
            .field("allowed_chat_ids", &self.allowed_chat_ids)
            .field("allowed_user_ids", &self.allowed_user_ids)
            .field("bot_open_id", &self.bot_open_id)
            .finish()
    }
}

/// The TS gateway loader and docs accept only `allow`/`ignore`; any other spelling falls back,
/// so the serialized default stays in that vocabulary and a save cannot write an inert value.
fn default_whatsapp_dm_policy() -> String {
    "allow".to_string()
}

fn default_whatsapp_group_policy() -> String {
    "ignore".to_string()
}

fn default_whatsapp_max_queue_size() -> usize {
    100
}

fn default_whatsapp_reconnect_max_ms() -> u64 {
    300_000
}

fn default_whatsapp_shared_session_id() -> String {
    "whatsapp".to_string()
}

fn default_whatsapp_media_max_size_mb() -> usize {
    50
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WhatsAppConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Gateway-facing fields rename to the camelCase spellings the TS
    /// gateway loader reads (ts-ipc/config.ts); snake_case stays as an
    /// alias so older config files still load, while daemon-side
    /// load->mutate->save rewrites keep the keys gateway-consumed.
    #[serde(
        default,
        rename = "phoneNumber",
        alias = "phone_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub phone_number: Option<String>,
    #[serde(default, rename = "allowFrom", alias = "allow_from")]
    pub allow_from: Vec<String>,
    #[serde(
        default = "default_whatsapp_dm_policy",
        rename = "dmPolicy",
        alias = "dm_policy"
    )]
    pub dm_policy: String,
    #[serde(
        default = "default_whatsapp_group_policy",
        rename = "groupPolicy",
        alias = "group_policy"
    )]
    pub group_policy: String,
    #[serde(
        default = "default_whatsapp_max_queue_size",
        rename = "maxQueueSize",
        alias = "max_queue_size"
    )]
    pub max_queue_size: usize,
    #[serde(
        default = "default_whatsapp_reconnect_max_ms",
        rename = "reconnectMaxMs",
        alias = "reconnect_max_ms"
    )]
    pub reconnect_max_ms: u64,
    #[serde(
        default = "default_whatsapp_shared_session_id",
        rename = "sharedSessionId",
        alias = "shared_session_id"
    )]
    pub shared_session_id: String,
    #[serde(
        default = "default_true",
        rename = "mediaEnabled",
        alias = "media_enabled"
    )]
    pub media_enabled: bool,
    #[serde(
        default = "default_whatsapp_media_max_size_mb",
        rename = "mediaMaxSizeMb",
        alias = "media_max_size_mb"
    )]
    pub media_max_size_mb: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

impl Default for WhatsAppConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            phone_number: None,
            allow_from: Vec::new(),
            dm_policy: default_whatsapp_dm_policy(),
            group_policy: default_whatsapp_group_policy(),
            max_queue_size: default_whatsapp_max_queue_size(),
            reconnect_max_ms: default_whatsapp_reconnect_max_ms(),
            shared_session_id: default_whatsapp_shared_session_id(),
            media_enabled: true,
            media_max_size_mb: default_whatsapp_media_max_size_mb(),
            proxy: None,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl fmt::Debug for WebConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebConfig")
            .field("token", &RedactedSecret(&self.token))
            .field("host", &self.host)
            .field("port", &self.port)
            .finish()
    }
}

/// Brave search and web retrieval configuration.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchConfig {
    /// Brave Search API key (falls back to `BRAVE_SEARCH_API_KEY` env var).
    #[serde(
        default,
        alias = "braveApiKey",
        skip_serializing_if = "Option::is_none"
    )]
    pub brave_api_key: Option<String>,
    /// Request timeout in seconds (default: 10s).
    #[serde(
        default,
        alias = "timeoutSecs",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout_secs: Option<u64>,
}

impl fmt::Debug for SearchConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchConfig")
            .field("brave_api_key", &RedactedSecret(&self.brave_api_key))
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

/// Image generation and editing configuration.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageConfig {
    /// Image model API key (falls back to `OPENAI_API_KEY` or `ANTHROPIC_API_KEY`).
    #[serde(default, alias = "apiKey", skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Image model API base URL (falls back to `OPENAI_BASE_URL`).
    #[serde(default, alias = "baseUrl", skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Image generation model name (falls back to `IMAGE_GEN_MODEL`, default `cogview-4-250304`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Request timeout in seconds (default: 60s).
    #[serde(
        default,
        alias = "timeoutSecs",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout_secs: Option<u64>,
}

impl fmt::Debug for ImageConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageConfig")
            .field("api_key", &RedactedSecret(&self.api_key))
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

/// Hard ceiling for one streaming LLM call; also the headless fallback, so keep it single.
pub const fn default_network_api_timeout_secs() -> u64 {
    300
}

/// Network, proxy, and outbound transport configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetworkConfig {
    /// Optional HTTP/HTTPS/SOCKS5 proxy URL for outbound requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Force HTTP/1.1 for outbound model API and tool requests (default: false, or `KERVAN_HTTP1_ONLY=1`).
    #[serde(default, alias = "http1Only")]
    pub http1_only: bool,
    /// Hard ceiling timeout in seconds for a single streaming model API call (default: 300).
    #[serde(default = "default_network_api_timeout_secs", alias = "apiTimeoutSecs")]
    pub api_timeout_secs: u64,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            proxy: None,
            http1_only: false,
            api_timeout_secs: default_network_api_timeout_secs(),
        }
    }
}

impl NetworkConfig {
    /// Check whether HTTP/1.1 should be forced. Evaluates both the typed
    /// `network.http1_only` knob and the `KERVAN_HTTP1_ONLY` environment variable
    /// with unified semantics (`1`, `true`, `yes`).
    pub fn should_force_http1(&self) -> bool {
        if self.http1_only {
            return true;
        }
        is_http1_only_env()
    }
}

fn default_mesh_bind_addr() -> String {
    "0.0.0.0".to_string()
}

fn default_mesh_listen_port() -> u16 {
    4242
}

fn default_mesh_max_peers() -> usize {
    32
}

fn default_mesh_heartbeat_interval_secs() -> u64 {
    15
}

fn default_mesh_connection_timeout_secs() -> u64 {
    60
}

/// Distributed Fleet Mesh configuration (Plan 23A).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeshConfig {
    /// Whether multi-host fleet mesh is enabled (default: false).
    #[serde(default)]
    pub enabled: bool,
    /// Local IPv4/IPv6 address to bind the mesh transport listener to (default: "0.0.0.0").
    #[serde(default = "default_mesh_bind_addr", alias = "bindAddr")]
    pub bind_addr: String,
    /// TCP port to listen for incoming mesh connections (default: 4242).
    #[serde(default = "default_mesh_listen_port", alias = "listenPort")]
    pub listen_port: u16,
    /// Human-readable node alias (e.g. "laptop-dev", "gpu-worker").
    /// If None, defaults to hostname.
    #[serde(default, alias = "nodeAlias", skip_serializing_if = "Option::is_none")]
    pub node_alias: Option<String>,
    /// Whether local network mDNS discovery is enabled (Plan 23B, default: true).
    #[serde(default = "default_true", alias = "discoveryEnabled")]
    pub discovery_enabled: bool,
    /// Maximum simultaneous peer connections (default: 32).
    #[serde(default = "default_mesh_max_peers", alias = "maxPeers")]
    pub max_peers: usize,
    /// Heartbeat / ping interval in seconds (default: 15).
    #[serde(
        default = "default_mesh_heartbeat_interval_secs",
        alias = "heartbeatIntervalSecs"
    )]
    pub heartbeat_interval_secs: u64,
    /// Inactivity connection timeout in seconds (default: 60).
    #[serde(
        default = "default_mesh_connection_timeout_secs",
        alias = "connectionTimeoutSecs"
    )]
    pub connection_timeout_secs: u64,
    /// Discovery operational mode: "active" (register & browse), "passive" (browse only), "disabled".
    #[serde(default = "default_discovery_mode", alias = "discoveryMode")]
    pub discovery_mode: String,
    /// Hardware and toolchain capabilities broadcast in discovery beacons (e.g. ["linux-x86_64", "cuda-12"]).
    #[serde(default, alias = "capabilities")]
    pub capabilities: Vec<String>,
    /// Whether UDP multicast beacon fallback is enabled (default: true).
    #[serde(default = "default_true", alias = "multicastEnabled")]
    pub multicast_enabled: bool,
    /// IPv4 multicast address and port for beacon fallback (default: "239.255.42.99:53535").
    #[serde(default = "default_multicast_addr", alias = "multicastAddr")]
    pub multicast_addr: String,
    /// Sandbox root for executing inbound remote sub-agent tasks (Stream 0x05).
    /// Remote agents never run in caller paths: each request gets an ephemeral
    /// directory (or git worktree for worktree-isolated teams) under this root.
    /// When unset, the node refuses inbound remote sub-agent execution.
    #[serde(
        default,
        alias = "remoteWorktreeBase",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_worktree_base: Option<String>,
    /// Explicit directory for mesh state files (`mesh_identity.json`, `mesh_peers.json`).
    /// When unset, resolves to the global user home directory (`~/.kervan/`).
    #[serde(default, alias = "stateDir", skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<String>,
    /// Store-level byte budget for the CAS deliverable cache (default 512 MiB).
    /// Blobs beyond the budget are evicted least-recently-used on commit and
    /// at startup. `0` disables enforcement (unbounded store).
    #[serde(default = "default_mesh_cas_budget_bytes", alias = "casBudgetBytes")]
    pub cas_budget_bytes: u64,
    /// Maximum concurrently executing inbound mesh frame handlers — mailbox
    /// envelopes, federated search, CAS fetch (default 8, issue #448).
    /// Additional frames are refused with a negative ack.
    #[serde(
        default = "default_mesh_inbound_concurrency",
        alias = "inboundConcurrency"
    )]
    pub inbound_concurrency: usize,
    /// Maximum concurrent inbound mesh connection handlers (issue #446).
    #[serde(
        default = "default_mesh_max_concurrent_connections",
        alias = "maxConcurrentConnections"
    )]
    pub max_concurrent_connections: usize,
}

fn default_mesh_cas_budget_bytes() -> u64 {
    crate::mesh::cas::DEFAULT_CAS_BUDGET_BYTES
}

fn default_mesh_inbound_concurrency() -> usize {
    crate::mesh::router::DEFAULT_INBOUND_HANDLER_CONCURRENCY
}

fn default_mesh_max_concurrent_connections() -> usize {
    64
}

fn default_discovery_mode() -> String {
    "active".to_string()
}

fn default_multicast_addr() -> String {
    "239.255.42.99:53535".to_string()
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: default_mesh_bind_addr(),
            listen_port: default_mesh_listen_port(),
            node_alias: None,
            discovery_enabled: default_true(),
            max_peers: default_mesh_max_peers(),
            heartbeat_interval_secs: default_mesh_heartbeat_interval_secs(),
            connection_timeout_secs: default_mesh_connection_timeout_secs(),
            discovery_mode: default_discovery_mode(),
            capabilities: Vec::new(),
            multicast_enabled: default_true(),
            multicast_addr: default_multicast_addr(),
            remote_worktree_base: None,
            state_dir: None,
            cas_budget_bytes: default_mesh_cas_budget_bytes(),
            inbound_concurrency: default_mesh_inbound_concurrency(),
            max_concurrent_connections: default_mesh_max_concurrent_connections(),
        }
    }
}

/// Helper to check the `KERVAN_HTTP1_ONLY` environment variable with normalized semantics.
pub fn is_http1_only_env() -> bool {
    if let Ok(val) = std::env::var("KERVAN_HTTP1_ONLY") {
        let v = val.trim().to_ascii_lowercase();
        v == "1" || v == "true" || v == "yes"
    } else {
        false
    }
}

/// Sync gateway configs between top-level flat fields and the nested `gateways` struct.
pub fn sync_gateways(config: &mut KervanConfig) {
    if let Some(ref tg) = config.telegram {
        config.gateways.telegram = tg.clone();
    } else if config.gateways.telegram != TelegramConfig::default() {
        config.telegram = Some(config.gateways.telegram.clone());
    }

    if let Some(ref fs) = config.feishu {
        config.gateways.feishu = fs.clone();
    } else if config.gateways.feishu != FeishuConfig::default() {
        config.feishu = Some(config.gateways.feishu.clone());
    }

    if let Some(ref wa) = config.whatsapp {
        config.gateways.whatsapp = wa.clone();
    } else if config.gateways.whatsapp != WhatsAppConfig::default() {
        config.whatsapp = Some(config.gateways.whatsapp.clone());
    }

    if let Some(ref wb) = config.web {
        config.gateways.web = wb.clone();
    } else if config.gateways.web != WebConfig::default() {
        config.web = Some(config.gateways.web.clone());
    }
}

fn default_api_type() -> String {
    "anthropic".to_string()
}
pub fn default_telemetry_enabled() -> bool {
    true
}
pub const fn default_tool_output_threshold_chars() -> usize {
    200_000
}

static TOOL_OUTPUT_THRESHOLD: AtomicUsize = AtomicUsize::new(default_tool_output_threshold_chars());

/// Set the process-wide tool-output threshold.
pub fn set_tool_output_threshold(chars: usize) {
    TOOL_OUTPUT_THRESHOLD.store(chars, Ordering::Relaxed);
}

/// Initialize the process-wide tool-output threshold from the loaded config.
/// Deprecated in favor of `set_tool_output_threshold`, kept for backwards compatibility.
pub fn init_tool_output_threshold(chars: usize) {
    set_tool_output_threshold(chars);
}

/// The effective global cap on a single tool output, in characters. The
/// executor applies the smaller of this and the tool's own per-tool limit,
/// so a tighter tool limit always wins.
pub fn tool_output_threshold() -> usize {
    TOOL_OUTPUT_THRESHOLD.load(Ordering::Relaxed)
}

static BASH_MAX_TIMEOUT_MS: AtomicU64 = AtomicU64::new(default_bash_max_timeout_ms());

/// Set the process-wide Bash timeout ceiling.
pub fn set_bash_max_timeout_ms(ms: u64) {
    BASH_MAX_TIMEOUT_MS.store(ms, Ordering::Relaxed);
}

/// Initialize the process-wide Bash timeout ceiling from the loaded config.
/// Deprecated in favor of `set_bash_max_timeout_ms`, kept for backwards compatibility.
pub fn init_bash_max_timeout_ms(ms: u64) {
    set_bash_max_timeout_ms(ms);
}

/// The effective hard ceiling for a single Bash invocation, in milliseconds.
/// The Bash tool clamps the per-call `timeout` input to this value, so a
/// longer test suite or build can be allowed via config without code changes.
pub fn bash_max_timeout_ms() -> u64 {
    BASH_MAX_TIMEOUT_MS.load(Ordering::Relaxed)
}

static BASH_ENV_ALLOWLIST_EXTRA: OnceLock<RwLock<Vec<String>>> = OnceLock::new();

fn bash_env_allowlist_slot() -> &'static RwLock<Vec<String>> {
    BASH_ENV_ALLOWLIST_EXTRA.get_or_init(|| RwLock::new(Vec::new()))
}

/// Normalize configured names before they are stored or compared.
///
/// A copy-pasted list arrives with padding (`" JAVA_HOME"`) and sometimes with
/// empty entries. The lookup in `allowed_child_env` is an exact string compare,
/// so a padded name matches nothing and the knob silently does nothing —
/// precisely the failure this knob exists to prevent. Trimming here is what makes
/// the stored value mean what the operator wrote.
pub(crate) fn normalize_bash_env_allowlist_names(extra: &[String]) -> Vec<String> {
    extra
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// True for a string that cannot name an environment variable at all.
///
/// `A=B` is an assignment, not a name, and a name containing whitespace is a
/// quoting mistake; neither can ever match a key in the child environment.
fn is_env_assignment_shaped(name: &str) -> bool {
    name.contains('=') || name.chars().any(char::is_whitespace)
}

/// Names in `extra` that the Bash tool will never inherit, whatever the
/// configuration says (the loader and shell-injection variables), plus names
/// that cannot name a variable at all.
///
/// Split out so the "configured but never applied" case is testable, and so a
/// silent no-op cannot hide behind a successful `config set`.
pub(crate) fn ignored_bash_env_allowlist_names(extra: &[String]) -> Vec<String> {
    let never = crate::tools::builtins::bash_tool::NEVER_INHERIT_ENV_KEYS;
    // `allowed_child_env` drops both lists, so both are reported: a configured
    // credential name (`KUBECONFIG`) is exactly as inert as `LD_PRELOAD`.
    let sensitive = crate::tools::builtins::bash_tool::SENSITIVE_ENV_KEYS;
    extra
        .iter()
        .map(|name| name.trim())
        .filter(|name| {
            is_env_assignment_shaped(name)
                || never.iter().any(|blocked| blocked == name)
                || sensitive.iter().any(|blocked| blocked == name)
        })
        .map(str::to_string)
        .collect()
}

/// Replace the configured extra pass-through list for Bash children.
///
/// The list is normalized and stored, but names that can never take effect are
/// reported: the whole promise of this knob is that the value is hot-applied,
/// so a name that will silently do nothing is a configuration mistake worth
/// saying out loud.
pub fn set_bash_env_allowlist(extra: Vec<String>) {
    let normalized = normalize_bash_env_allowlist_names(&extra);
    let ignored = ignored_bash_env_allowlist_names(&normalized);
    if !ignored.is_empty() {
        eprintln!(
            "warning: bash_env_allowlist names variables that are never inherited and will have no effect: {}",
            ignored.join(", ")
        );
    }
    if let Ok(mut guard) = bash_env_allowlist_slot().write() {
        *guard = normalized;
    }
}

/// Initialize the extra pass-through list from the loaded config.
pub fn init_bash_env_allowlist(extra: Vec<String>) {
    set_bash_env_allowlist(extra);
}

/// Environment variable names configured to pass through to Bash children in
/// addition to the built-in allowlist.
pub fn bash_env_allowlist_extra() -> Vec<String> {
    bash_env_allowlist_slot()
        .read()
        .map(|guard| guard.clone())
        .unwrap_or_default()
}

static MAX_PARALLEL_TOOLS: AtomicUsize = AtomicUsize::new(default_max_parallel_tools());

/// Set the process-wide parallel-tool cap. Clamped to minimum 1.
pub fn set_max_parallel_tools(n: usize) {
    MAX_PARALLEL_TOOLS.store(n.max(1), Ordering::Relaxed);
}

/// Initialize the process-wide parallel-tool cap from the loaded config.
/// Deprecated in favor of `set_max_parallel_tools`, kept for backwards compatibility.
pub fn init_max_parallel_tools(n: usize) {
    set_max_parallel_tools(n);
}

/// The effective cap on how many concurrency-safe tools run in parallel per
/// turn. A configured 0 is clamped to 1 — a zero-permit semaphore would deadlock
/// every tool call.
pub fn max_parallel_tools() -> usize {
    MAX_PARALLEL_TOOLS.load(Ordering::Relaxed).max(1)
}

impl Default for KervanConfig {
    fn default() -> Self {
        Self {
            trust_gate: crate::engine::trust::TrustGateConfig::default(),
            model: default_model(),
            fallback_models: Vec::new(),
            max_retries_per_model: default_max_retries(),
            api_type: default_api_type(),
            openai_base_url: None,
            context_window: default_context_window(),
            auto_compact_threshold_ratio: default_compact_threshold(),
            tool_output_threshold_chars: default_tool_output_threshold_chars(),
            max_turns: None,
            max_budget_usd: None,
            max_tokens: default_max_tokens(),
            bash_max_timeout_ms: default_bash_max_timeout_ms(),
            bash_env_allowlist: Vec::new(),
            max_parallel_tools: default_max_parallel_tools(),
            micro_compact_min_age_secs: default_micro_compact_min_age_secs(),
            micro_compact_min_chars: default_micro_compact_min_chars(),
            telemetry_enabled: default_telemetry_enabled(),
            mcp_enabled: default_mcp_enabled(),
            mcp_startup_timeout_secs: default_mcp_startup_timeout_secs(),
            mcp_call_timeout_secs: default_mcp_call_timeout_secs(),
            mcp_max_restarts: default_mcp_max_restarts(),
            mcp_deferred_tools: default_mcp_deferred_tools(),
            mcp_allow_project_scope: false,
            model_profiles: HashMap::new(),
            primary_profile: None,
            fallback_profiles: Vec::new(),
            teams: TeamsConfig::default(),
            fixtures: FixturesConfig::default(),
            catalog: CatalogConfig::default(),
            wake: WakeConfig::default(),
            gateways: GatewaysConfig::default(),
            telegram: None,
            feishu: None,
            whatsapp: None,
            web: None,
            search: SearchConfig::default(),
            image: ImageConfig::default(),
            network: NetworkConfig::default(),
            permissions: None,
            memory: crate::engine::memory::DecayConfig::default(),
            mesh: MeshConfig::default(),
            extra: HashMap::new(),
        }
    }
}

/// Normalized home-dir env value: trimmed, empty/whitespace → `None`
/// (issue #181 — a whitespace-padded `KERVAN_HOME` must not fork a second
/// config root; the TS `kervanHome()` helper applies the same trim).
fn normalized_env_dir(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Returns the config file path: ~/.kervan/config.json (or KERVAN_CONFIG_PATH if set).
pub fn config_path() -> PathBuf {
    if let Some(custom) = normalized_env_dir(std::env::var("KERVAN_CONFIG_PATH").ok()) {
        return PathBuf::from(custom);
    }
    crate::brand::home().join("config.json")
}

/// Load configuration from ~/.kervan/config.json.
/// If the file does not exist, creates a default config file and returns defaults.
/// If the file contains invalid JSON, logs a warning and returns defaults.
/// Missing fields are filled with defaults; unknown fields are preserved.
pub fn load_config() -> KervanConfig {
    load_config_from(&config_path())
}

/// Warn about configuration keys this build does not recognise (#457 finding 6).
///
/// Unknown top-level keys land in the flattened `extra` catch-all instead of
/// being rejected. A misspelled key therefore leaves its setting at the default
/// while the operator believes the restriction is on — a silent security
/// downgrade. Naming the keys turns that into a visible warning.
pub fn warn_unknown_config_keys(config: &KervanConfig) {
    if config.extra.is_empty() {
        return;
    }
    let mut names: Vec<&str> = config.extra.keys().map(String::as_str).collect();
    names.sort_unstable();
    eprintln!(
        "Warning: unrecognised configuration key(s): {}. A misspelled key leaves its setting at the default.",
        names.join(", ")
    );
}

/// Load configuration from a specific path (for testing).
pub fn load_config_from(path: &std::path::Path) -> KervanConfig {
    load_config_from_inner(path, true)
}

/// Load under an already-held `CONFIG_MUTEX`. Returns defaults on a missing
/// file WITHOUT writing a default file — `save_default_config_to` would
/// re-lock the non-reentrant mutex on the same thread and deadlock (#545).
fn load_config_from_unlocked(path: &std::path::Path) -> KervanConfig {
    load_config_from_inner(path, false)
}

fn load_config_from_inner(path: &std::path::Path, create_default_if_missing: bool) -> KervanConfig {
    let mut config = match std::fs::read_to_string(path) {
        Ok(content) => match serde_json::from_str::<KervanConfig>(&content) {
            Ok(config) => {
                warn_unknown_config_keys(&config);
                config
            }
            Err(e) => {
                eprintln!(
                    "Warning: invalid config JSON at {}: {}, using defaults",
                    path.display(),
                    e
                );
                KervanConfig::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Create default config file (skipped under the config mutex).
            if create_default_if_missing {
                if let Err(write_err) = save_default_config_to(path) {
                    eprintln!(
                        "Warning: could not create default config at {}: {}",
                        path.display(),
                        write_err
                    );
                }
            }
            KervanConfig::default()
        }
        Err(e) => {
            eprintln!(
                "Warning: could not read config at {}: {}, using defaults",
                path.display(),
                e
            );
            KervanConfig::default()
        }
    };

    // Normalize: auto-migrate old format to profiles if needed, sync the
    // active profile back to the legacy fields, and reconcile gateway shapes.
    finalize_config(&mut config);
    // Elevate legacy extra["permissions"] if config.permissions was omitted
    if config.permissions.is_none() {
        if let Some(perms_val) = config.extra.remove("permissions") {
            if let Ok(ctx) = serde_json::from_value::<
                crate::permissions::manager::ToolPermissionContext,
            >(perms_val.clone())
            {
                config.permissions = Some(ctx);
            } else {
                config.extra.insert("permissions".to_string(), perms_val);
            }
        }
    }
    config
}

/// Normalize config: if old format (model + fallback_models strings),
/// auto-convert to new format (model_profiles + primary_profile).
/// This is called automatically by `load_config_from`.
pub fn normalize_profiles(config: &mut KervanConfig) {
    if !config.model_profiles.is_empty() {
        return; // Already using new format
    }
    if config.model.is_empty() {
        return; // Nothing to migrate
    }

    // Auto-migrate old format → profiles
    let primary = ModelProfile {
        model: config.model.clone(),
        api_type: config.api_type.clone(),
        api_key: None, // API keys come from env vars or profile.api_key
        base_url: config.openai_base_url.clone(),
        context_window: config.context_window,
        auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
        max_retries_per_model: config.max_retries_per_model,
        unit_price: None,
    };
    config.model_profiles.insert("primary".to_string(), primary);
    config.primary_profile = Some("primary".to_string());

    for (i, m) in config.fallback_models.iter().enumerate() {
        let name = format!("fallback_{}", i);
        let p = ModelProfile {
            model: m.clone(),
            api_type: config.api_type.clone(), // inherit primary api_type
            api_key: None,
            base_url: config.openai_base_url.clone(),
            context_window: config.context_window,
            auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
            max_retries_per_model: config.max_retries_per_model,
            unit_price: None,
        };
        config.model_profiles.insert(name.clone(), p);
        config.fallback_profiles.push(name);
    }
}

/// Sync new format back to old format fields for backward compatibility.
/// This ensures that code using config.model and config.fallback_models
/// still works when the config uses model_profiles.
pub fn sync_profiles_to_legacy(config: &mut KervanConfig) {
    if config.model_profiles.is_empty() {
        return; // Nothing to sync
    }

    // Sync primary model
    if let Some(ref primary_name) = config.primary_profile {
        if let Some(primary_profile) = config.model_profiles.get(primary_name.as_str()) {
            config.model = primary_profile.model.clone();
            config.api_type = primary_profile.api_type.clone();
            config.context_window = primary_profile.context_window;
            config.auto_compact_threshold_ratio = primary_profile.auto_compact_threshold_ratio;
            // The retry chain reads only the top-level field — sync it too,
            // otherwise the per-profile value is parsed but never consumed.
            config.max_retries_per_model = primary_profile.max_retries_per_model;
        }
    }

    // Sync fallback_models from fallback_profiles
    config.fallback_models.clear();
    for fallback_name in config.fallback_profiles.iter() {
        if let Some(fallback_profile) = config.model_profiles.get(fallback_name.as_str()) {
            config.fallback_models.push(fallback_profile.model.clone());
        }
    }
}

/// Shared post-parse finalization (issue #420): auto-migrate legacy model
/// fields into profiles, sync the active profile back to the legacy
/// top-level fields, then reconcile the gateway shapes. EVERY entry point
/// that turns parsed JSON into live config must run this — otherwise a
/// profiles-only edit is inert (the daemon reads `model`, `context_window`,
/// `max_retries_per_model`, … from the legacy top-level fields), and a
/// profiles-only file without a top-level `"model"` resets the live model
/// to the serde default. Used by `load_config_from`,
/// `load_hierarchical_config`, `reload_config_from_path`, and
/// `apply_config_mutation` so the profile format behaves identically
/// before and after a restart.
pub fn finalize_config(config: &mut KervanConfig) {
    normalize_profiles(config);
    sync_profiles_to_legacy(config);
    sync_gateways(config);
}

/// Save the default configuration to ~/.kervan/config.json.
pub fn save_default_config() -> Result<(), std::io::Error> {
    save_default_config_to(&config_path())
}

/// Save the default configuration to a specific path (for testing).
pub fn save_default_config_to(path: &std::path::Path) -> Result<(), std::io::Error> {
    save_config_to(&KervanConfig::default(), path)
}

static CONFIG_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn save_config_to_unlocked(
    config: &KervanConfig,
    path: &std::path::Path,
) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let json = serde_json::to_string_pretty(config).map_err(std::io::Error::other)?;
    // Write via temp file + rename: a crash mid-write must not truncate the
    // real config (it carries the plaintext api_key and permission rules).
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Save a configuration to a specific path.
pub fn save_config_to(config: &KervanConfig, path: &std::path::Path) -> Result<(), std::io::Error> {
    let _guard = CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    save_config_to_unlocked(config, path)
}

/// Atomically modify the configuration file at `path` under process-wide mutual exclusion.
/// Loads the freshest state from disk, applies `mutate`, and saves it back (#524).
pub fn modify_config_file<F, T>(
    path: &std::path::Path,
    mutate: F,
) -> Result<(KervanConfig, T), std::io::Error>
where
    F: FnOnce(&mut KervanConfig) -> Result<T, std::io::Error>,
{
    let _guard = CONFIG_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = load_config_from_unlocked(path);
    let result = mutate(&mut config)?;
    save_config_to_unlocked(&config, path)?;
    Ok((config, result))
}

/// Single source of truth (SSOT) allowlist of configuration keys that an
/// untrusted repo-local `<cwd>/.kervan/config.json` is permitted to override.
///
/// Security boundary: All security-sensitive, operational, network, wake,
/// credential, permission, author, and MCP fields are strictly denied by construction.
pub const PROJECT_OVERRIDABLE_KEYS: &[&str] = &[
    // NOTE (#458): `mcp_allow_project_scope` is deliberately NOT here — a
    // repo-local config must not be able to authorize executing its own
    // MCP servers.
    "model",
    "primary_profile",
    "max_turns",
    "max_budget_usd",
    "teams.default_turn_limit",
    "teams.turn_limit",
    "teams.max_subagents_per_team",
    "teams.max_total_budget_usd",
    "teams.max_cost_per_agent",
    "teams.isolate_worktrees",
    "teams.git_merge_strategy",
    "teams.merge_strategy",
    // #208 W7: a workspace may only hide ITSELF from the fleet — the
    // override arm below refuses anything but "local-only" so an
    // untrusted repo-local config can never widen fleet exposure.
    "catalog.fleet_visibility",
];

impl KervanConfig {
    /// Save this configuration to ~/.kervan/config.json.
    pub fn save(&self) -> Result<(), std::io::Error> {
        save_config_to(self, &config_path())
    }

    /// Save this configuration to a specific path.
    pub fn save_to(&self, path: &std::path::Path) -> Result<(), std::io::Error> {
        save_config_to(self, path)
    }

    /// Merges project-local configuration overrides over `self` according to the
    /// strict `PROJECT_OVERRIDABLE_KEYS` allowlist.
    ///
    /// Any key not present in the allowlist is ignored with a warning naming the key
    /// (never the value).
    pub fn merge_project_override(&mut self, project_json: &serde_json::Value) {
        let Some(obj) = project_json.as_object() else {
            eprintln!("[config] Warning: project config must be a JSON object, ignoring");
            return;
        };

        // If primary_profile is present, process it first so profile defaults sync
        // before any explicit model override in the same project config is applied.
        if let Some(prof_val) = obj.get("primary_profile") {
            apply_project_key(self, "primary_profile", prof_val);
        }

        for (k, v) in obj {
            if k == "primary_profile" {
                continue;
            }
            if k == "teams" || k == "catalog" {
                // Section objects resolve their subkeys against the
                // allowlist in qualified form (`teams.x` / `catalog.x`).
                if let Some(section_obj) = v.as_object() {
                    for (sk, sv) in section_obj {
                        let qualified = format!("{k}.{sk}");
                        if PROJECT_OVERRIDABLE_KEYS.contains(&qualified.as_str()) {
                            apply_project_key(self, &qualified, sv);
                        } else {
                            eprintln!(
                                "[config] Warning: project config key '{}' is not permitted and was ignored",
                                qualified
                            );
                        }
                    }
                } else {
                    eprintln!(
                        "[config] Warning: project config key '{k}' is not permitted and was ignored"
                    );
                }
            } else if k.starts_with("teams.") || k.starts_with("catalog.") {
                if PROJECT_OVERRIDABLE_KEYS.contains(&k.as_str()) {
                    apply_project_key(self, k, v);
                } else {
                    eprintln!(
                        "[config] Warning: project config key '{}' is not permitted and was ignored",
                        k
                    );
                }
            } else if PROJECT_OVERRIDABLE_KEYS.contains(&k.as_str()) {
                apply_project_key(self, k, v);
            } else {
                eprintln!(
                    "[config] Warning: project config key '{}' is not permitted and was ignored",
                    k
                );
            }
        }
    }
}

fn apply_project_key(cfg: &mut KervanConfig, key: &str, val: &serde_json::Value) {
    match key {
        "model" => {
            if let Some(s) = val.as_str() {
                if !s.is_empty() {
                    cfg.model = s.to_string();
                    if let Some(ref p_name) = cfg.primary_profile {
                        if let Some(p) = cfg.model_profiles.get_mut(p_name) {
                            p.model = s.to_string();
                        }
                    }
                }
            }
        }
        "primary_profile" => {
            if let Some(s) = val.as_str() {
                if cfg.model_profiles.contains_key(s) {
                    cfg.primary_profile = Some(s.to_string());
                    sync_profiles_to_legacy(cfg);
                } else {
                    eprintln!(
                        "[config] Warning: project config primary_profile '{}' does not exist in global profiles and was ignored",
                        s
                    );
                }
            }
        }
        "max_turns" => {
            if let Some(n) = val.as_u64() {
                cfg.max_turns = Some(n as u32);
            } else if val.is_null() {
                cfg.max_turns = None;
            }
        }
        "max_budget_usd" => {
            if let Some(f) = val.as_f64() {
                cfg.max_budget_usd = Some(f);
            } else if let Some(n) = val.as_u64() {
                cfg.max_budget_usd = Some(n as f64);
            } else if val.is_null() {
                cfg.max_budget_usd = None;
            }
        }
        "teams.default_turn_limit" | "teams.turn_limit" => {
            if let Some(n) = val.as_u64() {
                cfg.teams.default_turn_limit = n as u32;
            }
        }
        "teams.max_subagents_per_team" => {
            if let Some(n) = val.as_u64() {
                cfg.teams.max_subagents_per_team = n as usize;
            }
        }
        "teams.max_total_budget_usd" => {
            if let Some(f) = val.as_f64() {
                cfg.teams.max_total_budget_usd = f;
            } else if let Some(n) = val.as_u64() {
                cfg.teams.max_total_budget_usd = n as f64;
            }
        }
        "teams.max_cost_per_agent" => {
            if let Some(f) = val.as_f64() {
                cfg.teams.max_cost_per_agent = Some(f);
            } else if let Some(n) = val.as_u64() {
                cfg.teams.max_cost_per_agent = Some(n as f64);
            } else if val.is_null() {
                cfg.teams.max_cost_per_agent = None;
            }
        }
        "teams.isolate_worktrees" => {
            if let Some(b) = val.as_bool() {
                cfg.teams.isolate_worktrees = b;
            }
        }
        "teams.git_merge_strategy" | "teams.merge_strategy" => {
            if let Some(s) = val.as_str() {
                match s {
                    "commit" => cfg.teams.git_merge_strategy = GitMergeStrategy::Commit,
                    "squash" => cfg.teams.git_merge_strategy = GitMergeStrategy::Squash,
                    _ => eprintln!(
                        "[config] Warning: unknown git_merge_strategy '{}' in project config was ignored",
                        s
                    ),
                }
            }
        }
        // #208 W7: the project-local override is OPT-OUT ONLY — only
        // "local-only" is accepted so a repo-local config can hide its own
        // workspace from the fleet but never widen exposure beyond what the
        // global config allows.
        "catalog.fleet_visibility" => {
            if val.as_str() == Some("local-only") {
                cfg.catalog.fleet_visibility =
                    crate::engine::catalog::store::FleetVisibility::LocalOnly;
            } else {
                eprintln!(
                    "[config] Warning: project config key 'catalog.fleet_visibility' only accepts 'local-only' and was ignored"
                );
            }
        }
        _ => {}
    }
}

/// Config CLI overrides passed at launch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigCliOverrides {
    pub model: Option<String>,
    pub profile: Option<String>,
}

/// Resolve a workspace cwd's project-local fleet-visibility override
/// (#208 W7). Opt-out only: returns `Some(LocalOnly)` when the workspace's
/// own `<cwd>/.kervan/config.json` asks to hide from the fleet; any other
/// value (or no config) leaves visibility at the caller's default. The
/// global config — the sole widening authority — is deliberately never
/// read here, so an untrusted repo config can only hide its own workspace.
pub fn workspace_fleet_visibility_override(
    cwd: &std::path::Path,
) -> Option<crate::engine::catalog::store::FleetVisibility> {
    let path = cwd.join(".kervan").join("config.json");
    let Ok(content) = std::fs::read_to_string(&path) else {
        return None;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) else {
        eprintln!(
            "[config] Warning: invalid JSON in workspace config at {}, ignoring fleet visibility override",
            path.display()
        );
        return None;
    };
    // Both the section form (`{"catalog":{"fleet_visibility":…}}`) and the
    // flat form (`"catalog.fleet_visibility":…`) resolve like
    // `merge_project_override` does for the active workspace.
    let raw = val
        .get("catalog")
        .and_then(|c| c.get("fleet_visibility"))
        .or_else(|| val.get("catalog.fleet_visibility"))
        .filter(|v| !v.is_null())?;
    if raw.as_str() == Some("local-only") {
        Some(crate::engine::catalog::store::FleetVisibility::LocalOnly)
    } else {
        eprintln!(
            "[config] Warning: workspace {} fleet_visibility override only accepts 'local-only' and was ignored",
            cwd.display()
        );
        None
    }
}

/// Apply environment variable overrides to the config.
/// Precedence:
/// - KERVAN_MODEL (fallback: ANTHROPIC_MODEL) overrides active model name.
/// - KERVAN_API_TYPE overrides primary API type.
/// - KERVAN_MAX_TURNS overrides max turns ceiling.
/// - KERVAN_MAX_BUDGET_USD overrides max budget ceiling.
/// - KERVAN_PROFILE overrides primary profile name (if it exists in model_profiles).
pub fn apply_env_override(config: &mut KervanConfig) {
    if let Ok(profile) = std::env::var("KERVAN_PROFILE") {
        if !profile.is_empty() && config.model_profiles.contains_key(&profile) {
            config.primary_profile = Some(profile);
            sync_profiles_to_legacy(config);
        }
    }

    if let Ok(model) = std::env::var("KERVAN_MODEL") {
        if !model.is_empty() {
            config.model = model.clone();
            if let Some(ref p_name) = config.primary_profile {
                if let Some(p) = config.model_profiles.get_mut(p_name) {
                    p.model = model;
                }
            }
        }
    } else if let Ok(model) = std::env::var("ANTHROPIC_MODEL") {
        if !model.is_empty() {
            config.model = model.clone();
            if let Some(ref p_name) = config.primary_profile {
                if let Some(p) = config.model_profiles.get_mut(p_name) {
                    p.model = model;
                }
            }
        }
    }

    if let Ok(api_type) = std::env::var("KERVAN_API_TYPE") {
        if !api_type.is_empty() {
            config.api_type = api_type.clone();
            if let Some(ref p_name) = config.primary_profile {
                if let Some(p) = config.model_profiles.get_mut(p_name) {
                    p.api_type = api_type;
                }
            }
        }
    }

    if let Ok(max_turns_str) = std::env::var("KERVAN_MAX_TURNS") {
        if let Ok(n) = max_turns_str.parse::<u32>() {
            config.max_turns = Some(n);
        }
    }

    if let Ok(max_budget_str) = std::env::var("KERVAN_MAX_BUDGET_USD") {
        if let Ok(f) = max_budget_str.parse::<f64>() {
            config.max_budget_usd = Some(f);
        }
    }
}

/// Loads configuration following the 5-tier deterministic hierarchy:
/// 1. Built-in defaults
/// 2. Global user configuration (~/.kervan/config.json OR custom_global_path)
/// 3. Project-local configuration (<cwd>/.kervan/config.json, allowlist only)
/// 4. Environment variable overrides (KERVAN_MODEL, ANTHROPIC_MODEL, etc.)
/// 5. CLI launch flags (--model, --profile)
pub fn load_hierarchical_config(
    custom_global_path: Option<&std::path::Path>,
    cwd: &std::path::Path,
    cli_overrides: Option<&ConfigCliOverrides>,
) -> KervanConfig {
    // Tier 1 & 2: Load global configuration (or custom path)
    let mut cfg = match custom_global_path {
        Some(p) => load_config_from(p),
        None => load_config(),
    };

    // Tier 3: Merge project-local configuration (<cwd>/.kervan/config.json)
    let project_cfg_path = cwd.join(".kervan").join("config.json");
    let is_same_file = match custom_global_path {
        Some(p) => {
            if let (Ok(p1), Ok(p2)) = (p.canonicalize(), project_cfg_path.canonicalize()) {
                p1 == p2
            } else {
                p == project_cfg_path
            }
        }
        None => {
            let global_path = config_path();
            if let (Ok(p1), Ok(p2)) = (global_path.canonicalize(), project_cfg_path.canonicalize())
            {
                p1 == p2
            } else {
                global_path == project_cfg_path
            }
        }
    };

    if !is_same_file && project_cfg_path.exists() {
        match std::fs::read_to_string(&project_cfg_path) {
            Ok(content) => match serde_json::from_str::<serde_json::Value>(&content) {
                Ok(val) => {
                    cfg.merge_project_override(&val);
                }
                Err(e) => {
                    eprintln!(
                        "[config] Warning: invalid JSON in project config at {}: {}",
                        project_cfg_path.display(),
                        e
                    );
                }
            },
            Err(e) => {
                eprintln!(
                    "[config] Warning: could not read project config at {}: {}",
                    project_cfg_path.display(),
                    e
                );
            }
        }
    }

    // Tier 4: Environment variable overrides
    apply_env_override(&mut cfg);

    // Tier 5: CLI launch flags
    if let Some(overrides) = cli_overrides {
        if let Some(ref prof) = overrides.profile {
            if cfg.model_profiles.contains_key(prof) {
                cfg.primary_profile = Some(prof.clone());
                sync_profiles_to_legacy(&mut cfg);
            } else {
                eprintln!(
                    "[config] Warning: CLI --profile '{}' does not exist in model_profiles",
                    prof
                );
            }
        }
        if let Some(ref model) = overrides.model {
            cfg.model = model.clone();
            if let Some(ref p_name) = cfg.primary_profile {
                if let Some(p) = cfg.model_profiles.get_mut(p_name) {
                    p.model = model.clone();
                }
            }
        }
    }

    // Final synchronization (normalize profiles, sync to legacy, gateways)
    finalize_config(&mut cfg);

    cfg
}

/// Errors occurring during runtime configuration mutation (`config.set`).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigMutationError {
    #[error(
        "Modifying secrets via config.set is prohibited for security. Please edit ~/.kervan/config.json directly."
    )]
    SecretNotAllowed,
    #[error("Unknown or unmodifiable configuration key '{0}'")]
    UnknownKey(String),
    #[error("Modifying privileged key '{0}' requires confirm: true")]
    ConfirmationRequired(String),
    #[error("Invalid value for key '{key}': {detail}")]
    InvalidValue { key: String, detail: String },
    #[error("IO error saving config: {0}")]
    IoError(String),
}

/// Errors occurring during configuration hot-reload (`config.reload`).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigReloadError {
    #[error("Config file not found: {0}")]
    NotFound(String),
    #[error("IO error reading config file: {0}")]
    IoError(String),
    #[error("Invalid config JSON: {0}")]
    InvalidJson(String),
}

/// Summary outcome of a configuration hot-reload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReloadOutcome {
    pub non_reloadable_ignored: Vec<String>,
}

/// Returns true if a key name contains secret credentials that should never be
/// accepted or displayed via dynamic IPC mutation.
pub fn is_secret_config_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("api-key")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
}

/// Returns true if modifying the key requires explicit operator confirmation (`confirm: true`).
pub fn is_privileged_config_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.starts_with("permissions.")
        || lower == "permissions"
        || lower.starts_with("network.")
        || lower == "network"
        || lower.starts_with("wake.webhook_bind")
        || lower == "teams.tool_permissions"
        || lower.starts_with("mesh.")
        || lower == "mesh"
        || lower == "bash_env_allowlist"
}

/// Returns true if the key is recognized and allowed to be mutated.
pub fn is_allowed_config_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    if is_secret_config_key(&lower) {
        return false;
    }
    matches!(
        lower.as_str(),
        "model"
            | "max_turns"
            | "max_budget_usd"
            | "max_tokens"
            | "context_window"
            | "auto_compact_threshold_ratio"
            | "max_retries_per_model"
            | "tool_output_threshold_chars"
            | "bash_max_timeout_ms"
            // Env pass-through for Bash children. Allowed so it is hot-reloadable
            // instead of needing a restart, but privileged below: it widens what
            // a subprocess can see, so a silent agent-driven change is not ok.
            // Scope of that gate: the IPC (config.set) path only. Anyone who can
            // write config.json and trigger a reload applies it regardless —
            // true of every privileged key, not just this one.
            | "bash_env_allowlist"
            | "max_parallel_tools"
            | "primary_profile"
            | "telemetry_enabled"
            | "mcp_enabled"
            | "mcp_startup_timeout_secs"
            | "mcp_call_timeout_secs"
            | "mcp_max_restarts"
            | "micro_compact_min_age_secs"
            | "micro_compact_min_chars"
            | "system_prompt"
            | "openai_base_url"
            | "api_type"
            | "teams.tool_permissions"
            | "wake.webhook_bind"
            // The bare block key (set/replace the whole permissions object);
            // is_privileged_config_key already requires confirm: true for it.
            | "permissions"
    ) || lower.starts_with("catalog.")
        || lower.starts_with("teams.")
        || lower.starts_with("search.")
        || lower.starts_with("image.")
        || lower.starts_with("memory.")
        || lower.starts_with("network.")
        || lower.starts_with("permissions.")
        || lower.starts_with("gateways.")
        || lower.starts_with("wake.")
        || lower.starts_with("mesh.")
}

/// Insert or update a value in a nested JSON structure via dot-separated path.
pub fn apply_json_path(
    root: &mut serde_json::Value,
    path: &str,
    value: serde_json::Value,
) -> Result<(), String> {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.is_empty() {
        return Err("empty key".to_string());
    }
    let mut current = root;
    for &part in &parts[..parts.len() - 1] {
        if !current.is_object() {
            *current = serde_json::json!({});
        }
        current = current
            .as_object_mut()
            .unwrap()
            .entry(part)
            .or_insert_with(|| serde_json::json!({}));
    }
    let last = parts[parts.len() - 1];
    if !current.is_object() {
        *current = serde_json::json!({});
    }
    current
        .as_object_mut()
        .unwrap()
        .insert(last.to_string(), value);
    Ok(())
}

/// Serialized (camelCase) targets for the gateway-facing leaves whose
/// serde fields rename away from their snake_case names — see the renames
/// on `TelegramConfig` / `FeishuConfig` / `WhatsAppConfig` (the TS gateway
/// loader reads the camelCase spellings only). Every leaf maps to exactly
/// one target across all four gateway sections — `allowed_chat_ids`
/// appears in BOTH telegram and feishu with the same target — so a flat
/// leaf table is unambiguous.
const GATEWAY_LEAF_RENAMES: &[(&str, &str)] = &[
    ("allowed_chat_ids", "allowedChatIds"),
    ("app_id", "appId"),
    ("app_secret", "appSecret"),
    ("phone_number", "phoneNumber"),
    ("allow_from", "allowFrom"),
    ("dm_policy", "dmPolicy"),
    ("group_policy", "groupPolicy"),
    ("max_queue_size", "maxQueueSize"),
    ("reconnect_max_ms", "reconnectMaxMs"),
    ("shared_session_id", "sharedSessionId"),
    ("media_enabled", "mediaEnabled"),
    ("media_max_size_mb", "mediaMaxSizeMb"),
    ("escalation_chat_id", "escalationChatId"),
];

/// Rewrites a dotted mutation key under `gateways.*` so its leaf segment
/// lands on the serialized spelling. The live struct serializes the
/// gateway-facing leaves in camelCase; inserting the snake_case spelling
/// verbatim leaves the object carrying BOTH spellings, and serde rejects
/// the duplicate field on load — the mutation would fail with a confusing
/// `InvalidValue` even though the key is allowed. The leaf match is
/// case-insensitive (issue #181) so an odd-cased leaf such as
/// `gateways.whatsapp.DM_POLICY` normalizes to the canonical spelling
/// instead of landing verbatim as an ignored unknown field.
/// Non-gateway keys (and gateway leaves with no rename) pass through
/// unchanged.
fn normalize_gateway_mutation_key(key: &str) -> String {
    if !key.to_ascii_lowercase().starts_with("gateways.") {
        return key.to_string();
    }
    let mut parts: Vec<&str> = key.split('.').collect();
    let Some(last) = parts.last_mut() else {
        return key.to_string();
    };
    if let Some((_, target)) = GATEWAY_LEAF_RENAMES
        .iter()
        .find(|(leaf, _)| last.eq_ignore_ascii_case(leaf))
    {
        *last = target;
    }
    parts.join(".")
}

/// A legacy top-level key edit captured before the profile→legacy sync, so
/// it can be written through to the active profile (issue #420). When
/// profiles are in use the profile is the source of truth; the fields
/// mirror the ones `sync_profiles_to_legacy` re-derives.
#[derive(Default)]
struct LegacyProfileEdit {
    model: Option<String>,
    api_type: Option<String>,
    context_window: Option<u64>,
    auto_compact_threshold_ratio: Option<f64>,
    max_retries_per_model: Option<u32>,
}

impl LegacyProfileEdit {
    fn has_edit(&self) -> bool {
        self.model.is_some()
            || self.api_type.is_some()
            || self.context_window.is_some()
            || self.auto_compact_threshold_ratio.is_some()
            || self.max_retries_per_model.is_some()
    }
}

/// Apply a mutation to `cfg`, validating keys, permissions, and deserialization.
/// Also updates any corresponding process-wide atomics (`max_parallel_tools`,
/// `bash_max_timeout_ms`, `tool_output_threshold_chars`, `bash_env_allowlist`).
pub fn apply_config_mutation(
    cfg: &mut KervanConfig,
    key: &str,
    value: serde_json::Value,
    confirm: bool,
) -> Result<serde_json::Value, ConfigMutationError> {
    if is_secret_config_key(key) {
        return Err(ConfigMutationError::SecretNotAllowed);
    }
    if !is_allowed_config_key(key) {
        return Err(ConfigMutationError::UnknownKey(key.to_string()));
    }
    if is_privileged_config_key(key) && !confirm {
        return Err(ConfigMutationError::ConfirmationRequired(key.to_string()));
    }

    // The JSON path is the user's key with the gateway leaf spelled the
    // way the struct serializes it; errors and echoes keep the user's
    // original spelling.
    let path_key = normalize_gateway_mutation_key(key);

    let mut root = serde_json::to_value(&*cfg).map_err(|e| ConfigMutationError::InvalidValue {
        key: key.to_string(),
        detail: e.to_string(),
    })?;

    apply_json_path(&mut root, &path_key, value.clone()).map_err(|e| {
        ConfigMutationError::InvalidValue {
            key: key.to_string(),
            detail: e,
        }
    })?;

    // Try deserializing. If it fails and value was a string, attempt string-to-number/bool coercion.
    let mut parsed: Result<KervanConfig, serde_json::Error> = serde_json::from_value(root.clone());
    if parsed.is_err() {
        if let serde_json::Value::String(ref s) = value {
            let mut coerced = None;
            if let Ok(n) = s.parse::<u64>() {
                coerced = Some(serde_json::Value::Number(n.into()));
            } else if let Ok(f) = s.parse::<f64>() {
                if let Some(num) = serde_json::Number::from_f64(f) {
                    coerced = Some(serde_json::Value::Number(num));
                }
            } else if let Ok(b) = s.parse::<bool>() {
                coerced = Some(serde_json::Value::Bool(b));
            }

            if let Some(coerced_val) = coerced {
                let _ = apply_json_path(&mut root, &path_key, coerced_val);
                parsed = serde_json::from_value(root.clone());
            }
        }
    }

    let mut new_cfg = parsed.map_err(|e| ConfigMutationError::InvalidValue {
        key: key.to_string(),
        detail: e.to_string(),
    })?;

    // Capture legacy-key edits BEFORE finalize_config re-derives the legacy
    // top-level fields from the active profile (issue #420): with profiles
    // in use the profile is the source of truth, so an edit to a legacy key
    // (`config.set model`, `context_window`, …) must WRITE THROUGH to the
    // active profile — the same reverse sync `apply_project_key`'s "model"
    // arm and the `KERVAN_MODEL` env handling perform. Without this, the
    // profile→legacy sync would silently undo the mutation.
    let mut edit = LegacyProfileEdit::default();
    match key {
        "model" => edit.model = Some(new_cfg.model.clone()),
        "api_type" => edit.api_type = Some(new_cfg.api_type.clone()),
        "context_window" => edit.context_window = Some(new_cfg.context_window),
        "auto_compact_threshold_ratio" => {
            edit.auto_compact_threshold_ratio = Some(new_cfg.auto_compact_threshold_ratio)
        }
        "max_retries_per_model" => edit.max_retries_per_model = Some(new_cfg.max_retries_per_model),
        _ => {}
    }

    // Same finalization as the loaders (issue #420): profile edits (e.g.
    // `config.set primary_profile`) must sync profile values into the
    // legacy top-level fields so the live state and the persisted file stay
    // consistent — the legacy fields are what every new connection reads.
    finalize_config(&mut new_cfg);

    // Write a legacy-key edit through to the active profile, then re-derive
    // the legacy fields so both representations agree.
    if edit.has_edit() {
        if let Some(p) = new_cfg
            .primary_profile
            .as_ref()
            .and_then(|name| new_cfg.model_profiles.get_mut(name))
        {
            if let Some(m) = edit.model {
                p.model = m;
            }
            if let Some(t) = edit.api_type {
                p.api_type = t;
            }
            if let Some(w) = edit.context_window {
                p.context_window = w;
            }
            if let Some(r) = edit.auto_compact_threshold_ratio {
                p.auto_compact_threshold_ratio = r;
            }
            if let Some(n) = edit.max_retries_per_model {
                p.max_retries_per_model = n;
            }
        }
        sync_profiles_to_legacy(&mut new_cfg);
    }

    // Update live atomics if applicable
    if key == "max_parallel_tools" {
        set_max_parallel_tools(new_cfg.max_parallel_tools);
    } else if key == "bash_max_timeout_ms" {
        set_bash_max_timeout_ms(new_cfg.bash_max_timeout_ms);
    } else if key == "tool_output_threshold_chars" {
        set_tool_output_threshold(new_cfg.tool_output_threshold_chars);
    } else if key == "bash_env_allowlist" {
        set_bash_env_allowlist(new_cfg.bash_env_allowlist.clone());
    }

    *cfg = new_cfg;
    Ok(value)
}

/// Apply Tier 3 (workspace `<cwd>/.kervan/config.json`) then Tier 4 (environment)
/// overrides to a freshly loaded config, in the same order as the startup loader
/// so environment variables win. `cwd` is the session/workspace cwd; `None`
/// falls back to the process cwd.
pub fn apply_project_and_env_overrides(config: &mut KervanConfig, cwd: Option<&std::path::Path>) {
    let cwd = match cwd {
        Some(c) => c.to_path_buf(),
        None => match std::env::current_dir() {
            Ok(c) => c,
            Err(_) => {
                apply_env_override(config);
                return;
            }
        },
    };
    let project_cfg_path = cwd.join(".kervan").join("config.json");
    let global_path = config_path();
    let is_same =
        if let (Ok(p1), Ok(p2)) = (global_path.canonicalize(), project_cfg_path.canonicalize()) {
            p1 == p2
        } else {
            global_path == project_cfg_path
        };
    if !is_same && project_cfg_path.exists() {
        match std::fs::read_to_string(&project_cfg_path) {
            Ok(content) => match serde_json::from_str::<serde_json::Value>(&content) {
                Ok(val) => config.merge_project_override(&val),
                Err(e) => eprintln!(
                    "[config] Warning: invalid JSON in project config at {}: {}",
                    project_cfg_path.display(),
                    e
                ),
            },
            Err(e) => eprintln!(
                "[config] Warning: could not read project config at {}: {}",
                project_cfg_path.display(),
                e
            ),
        }
    }
    apply_env_override(config);
}

/// Reloads configuration from `path` into `current`, using the process cwd for
/// workspace overrides. See [`reload_config_from_path_with_cwd`] to supply the
/// session cwd explicitly.
pub fn reload_config_from_path(
    current: &mut KervanConfig,
    path: &std::path::Path,
) -> Result<ReloadOutcome, ConfigReloadError> {
    let cwd = std::env::current_dir().ok();
    reload_config_from_path_with_cwd(current, path, cwd.as_deref())
}

/// Reloads configuration from `path` into `current`, applying workspace and
/// environment overrides with an explicit `cwd` (test seam + daemon session cwd).
pub fn reload_config_from_path_with_cwd(
    current: &mut KervanConfig,
    path: &std::path::Path,
    cwd: Option<&std::path::Path>,
) -> Result<ReloadOutcome, ConfigReloadError> {
    if !path.exists() {
        return Err(ConfigReloadError::NotFound(path.display().to_string()));
    }
    let content =
        std::fs::read_to_string(path).map_err(|e| ConfigReloadError::IoError(e.to_string()))?;

    let mut new_cfg: KervanConfig = serde_json::from_str(&content)
        .map_err(|e| ConfigReloadError::InvalidJson(e.to_string()))?;

    // Tier 3 then Tier 4, in startup order: workspace overrides first, then
    // environment overrides so env still wins after a reload (#545).
    apply_project_and_env_overrides(&mut new_cfg, cwd);

    // Same finalization as the startup loader (issue #420): without
    // normalize_profiles + sync_profiles_to_legacy a profiles-only edit is
    // inert, and a profiles-only file without a top-level "model" resets
    // the live model to the serde default.
    finalize_config(&mut new_cfg);

    let mut non_reloadable_ignored = Vec::new();
    if current.wake.webhook_bind != new_cfg.wake.webhook_bind {
        non_reloadable_ignored
            .push("wake.webhook_bind (requires daemon restart to rebind socket)".to_string());
        new_cfg.wake.webhook_bind = current.wake.webhook_bind.clone();
    }
    if current.openai_base_url != new_cfg.openai_base_url {
        non_reloadable_ignored
            .push("openai_base_url (already built API client requires daemon restart)".to_string());
        new_cfg.openai_base_url = current.openai_base_url.clone();
    }
    if current.api_type != new_cfg.api_type {
        non_reloadable_ignored
            .push("api_type (already built API client requires daemon restart)".to_string());
        new_cfg.api_type = current.api_type.clone();
    }
    if current.mesh.bind_addr != new_cfg.mesh.bind_addr
        || current.mesh.listen_port != new_cfg.mesh.listen_port
        || current.mesh.cas_budget_bytes != new_cfg.mesh.cas_budget_bytes
        || current.mesh.inbound_concurrency != new_cfg.mesh.inbound_concurrency
    {
        non_reloadable_ignored.push(
            "mesh.bind_addr/listen_port/cas_budget_bytes/inbound_concurrency (requires daemon restart to rebind the mesh listener, resize the CAS budget, or apply the inbound concurrency cap)"
                .to_string(),
        );
        new_cfg.mesh.bind_addr = current.mesh.bind_addr.clone();
        new_cfg.mesh.listen_port = current.mesh.listen_port;
        new_cfg.mesh.cas_budget_bytes = current.mesh.cas_budget_bytes;
        new_cfg.mesh.inbound_concurrency = current.mesh.inbound_concurrency;
    }

    set_tool_output_threshold(new_cfg.tool_output_threshold_chars);
    set_bash_max_timeout_ms(new_cfg.bash_max_timeout_ms);
    set_max_parallel_tools(new_cfg.max_parallel_tools);
    set_bash_env_allowlist(new_cfg.bash_env_allowlist.clone());

    *current = new_cfg;
    Ok(ReloadOutcome {
        non_reloadable_ignored,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Serializes tests that mutate process-global env vars: `std::env` is
    /// process-wide, so parallel test threads would otherwise race and fail
    /// intermittently.
    static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn config_in(dir: &std::path::Path) -> PathBuf {
        dir.join("config.json")
    }

    #[test]
    fn test_default_values() {
        let config = KervanConfig::default();
        assert_eq!(config.model, "claude-sonnet-4-20250514");
        assert!(config.fallback_models.is_empty());
        assert_eq!(config.max_retries_per_model, 2);
        assert_eq!(config.teams, TeamsConfig::default());
        assert!(config.teams.enabled);
        assert_eq!(config.teams.max_subagents_per_team, 8);
        // Agentic-safe defaults: the turn limit must not bind before the
        // per-agent cost cap or wall-clock timeout; the team-total budget
        // must cover a fully-staffed team at the per-agent cap.
        assert_eq!(config.teams.default_turn_limit, 50);
        assert_eq!(config.teams.max_total_budget_usd, 10.0);
        assert_eq!(config.teams.max_cost_per_agent, Some(1.0));
        assert_eq!(config.teams.agent_timeout_secs, 900);
        assert_eq!(config.teams.max_tokens_per_agent, None);
        assert!(config.teams.lean_subagent_context);
        assert_eq!(config.bash_max_timeout_ms, 600_000);
        assert!(config.extra.is_empty());
    }

    #[test]
    fn test_teams_config_custom_json() {
        let json_data = r#"{
            "teams": {
                "enabled": false,
                "max_subagents_per_team": 16,
                "max_total_budget_usd": 5.0,
                "default_turn_limit": 20,
                "step_by_step_default": true
            }
        }"#;
        let config: KervanConfig = serde_json::from_str(json_data).unwrap();
        assert!(!config.teams.enabled);
        assert_eq!(config.teams.max_subagents_per_team, 16);
        assert_eq!(config.teams.max_total_budget_usd, 5.0);
        assert_eq!(config.teams.default_turn_limit, 20);
        assert!(config.teams.step_by_step_default);
    }

    #[test]
    fn test_teams_lean_subagent_context_knob() {
        // Missing knob = lean sub-agent context ON (the point of #141).
        let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
        assert!(config.teams.lean_subagent_context);
        // Opt-out restores exact full prompt inheritance for sub-agents.
        let config: KervanConfig =
            serde_json::from_str(r#"{"teams": {"lean_subagent_context": false}}"#).unwrap();
        assert!(!config.teams.lean_subagent_context);
    }

    #[test]
    fn test_teams_tool_permissions_knob() {
        // Missing knob = the safe read-only default.
        let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
        assert_eq!(config.teams.tool_permissions, TeamToolPermissions::ReadOnly);

        for (raw, expected) in [
            ("inherit", TeamToolPermissions::Inherit),
            ("bypass", TeamToolPermissions::Bypass),
            ("read_only", TeamToolPermissions::ReadOnly),
        ] {
            let json = format!(r#"{{"teams": {{"tool_permissions": "{raw}"}}}}"#);
            let config: KervanConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(config.teams.tool_permissions, expected);
        }

        // Unknown values must fail loudly, not fall back to read-only.
        let bad: Result<KervanConfig, _> =
            serde_json::from_str(r#"{"teams": {"tool_permissions": "yolo"}}"#);
        assert!(bad.is_err());
    }

    #[test]
    fn test_teams_telemetry_emit_knob() {
        // Missing knob = rollup emit stays ON (24A per-agent lines unconditional).
        let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
        assert!(config.teams.telemetry_emit);
        let config: KervanConfig =
            serde_json::from_str(r#"{"teams": {"telemetry_emit": false}}"#).unwrap();
        assert!(!config.teams.telemetry_emit);
    }

    #[test]
    fn test_teams_max_upstream_chars_knob() {
        let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
        assert_eq!(config.teams.max_upstream_chars, 8000);
        let config: KervanConfig =
            serde_json::from_str(r#"{"teams": {"max_upstream_chars": 2000}}"#).unwrap();
        assert_eq!(config.teams.max_upstream_chars, 2000);
    }

    #[test]
    fn test_file_not_exist_creates_default() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        assert!(!path.exists());

        let config = load_config_from(&path);
        assert_eq!(config.model, "claude-sonnet-4-20250514");
        assert!(path.exists(), "config file should be created");

        // Verify the created file is valid JSON with correct defaults
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: KervanConfig = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed.model, "claude-sonnet-4-20250514");
    }

    #[test]
    fn test_invalid_json_fallback() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        std::fs::write(&path, "not valid json {{{").unwrap();

        let config = load_config_from(&path);
        assert_eq!(config.model, "claude-sonnet-4-20250514");
        assert_eq!(config.max_retries_per_model, 2);
    }

    #[test]
    fn test_missing_fields_filled() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        // Only specify model, missing fallback_models and max_retries_per_model
        std::fs::write(&path, r#"{"model": "claude-opus-4-20250514"}"#).unwrap();

        let config = load_config_from(&path);
        assert_eq!(config.model, "claude-opus-4-20250514");
        assert!(config.fallback_models.is_empty());
        assert_eq!(config.max_retries_per_model, 2);
    }

    #[test]
    fn test_unknown_fields_preserved() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        std::fs::write(
            &path,
            r#"{
            "model": "claude-sonnet-4-20250514",
            "fallback_models": [],
            "max_retries_per_model": 2,
            "future_feature": true,
            "theme": "dark"
        }"#,
        )
        .unwrap();

        let config = load_config_from(&path);
        assert_eq!(config.extra.get("future_feature"), Some(&Value::Bool(true)));
        assert_eq!(
            config.extra.get("theme"),
            Some(&Value::String("dark".to_string()))
        );
    }

    #[test]
    fn test_env_override_model() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Save and restore so we don't leak global state to other tests.
        let original = std::env::var("ANTHROPIC_MODEL").ok();
        std::env::set_var("ANTHROPIC_MODEL", "claude-opus-4-20250514");
        let mut config = KervanConfig::default();
        apply_env_override(&mut config);
        assert_eq!(config.model, "claude-opus-4-20250514");
        match original {
            Some(v) => std::env::set_var("ANTHROPIC_MODEL", v),
            None => std::env::remove_var("ANTHROPIC_MODEL"),
        }
    }

    #[test]
    fn test_env_override_not_set() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Save and restore so we don't leak global state to other tests.
        let original = std::env::var("ANTHROPIC_MODEL").ok();
        std::env::remove_var("ANTHROPIC_MODEL");
        let mut config = KervanConfig::default();
        apply_env_override(&mut config);
        assert_eq!(config.model, "claude-sonnet-4-20250514");
        match original {
            Some(v) => std::env::set_var("ANTHROPIC_MODEL", v),
            None => std::env::remove_var("ANTHROPIC_MODEL"),
        }
    }

    #[test]
    fn load_config_from_unlocked_does_not_write_default_file() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        // Under CONFIG_MUTEX, writing a default file would recursively lock the
        // non-reentrant mutex and deadlock (#545).
        let cfg = load_config_from_unlocked(&path);
        assert_eq!(cfg.model, KervanConfig::default().model);
        assert!(
            !path.exists(),
            "unlocked loader must not create a default file"
        );
    }

    #[test]
    fn modify_config_file_on_missing_path_persists_mutation() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        let (cfg, ()) = modify_config_file(&path, |c| {
            c.max_turns = Some(3);
            Ok(())
        })
        .unwrap();
        assert_eq!(cfg.max_turns, Some(3));
        assert!(path.exists());
    }

    #[test]
    fn reload_applies_workspace_then_env_overrides_in_order() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().unwrap();

        // Workspace fixture (Tier 3): only overridable keys take effect.
        let workspace_dir = dir.path().join("workspace");
        std::fs::create_dir_all(workspace_dir.join(".kervan")).unwrap();
        std::fs::write(
            workspace_dir.join(".kervan").join("config.json"),
            r#"{"model":"workspace-model","max_turns":7,"api_key":"must-not-apply"}"#,
        )
        .unwrap();

        // Global config on disk (Tier 2).
        let global_path = config_in(dir.path());
        std::fs::write(&global_path, r#"{"model":"disk-model","max_turns":25}"#).unwrap();

        let original_model = std::env::var("KERVAN_MODEL").ok();
        let original_turns = std::env::var("KERVAN_MAX_TURNS").ok();
        std::env::remove_var("KERVAN_MODEL");
        std::env::remove_var("KERVAN_MAX_TURNS");

        // Without env: workspace override wins over disk.
        let mut cfg = KervanConfig::default();
        reload_config_from_path_with_cwd(&mut cfg, &global_path, Some(&workspace_dir)).unwrap();
        assert_eq!(cfg.model, "workspace-model");
        assert_eq!(cfg.max_turns, Some(7));

        // With env: env wins over workspace — precedence preserved on reload.
        std::env::set_var("KERVAN_MODEL", "env-model");
        std::env::set_var("KERVAN_MAX_TURNS", "99");
        let mut cfg2 = KervanConfig::default();
        reload_config_from_path_with_cwd(&mut cfg2, &global_path, Some(&workspace_dir)).unwrap();
        assert_eq!(cfg2.model, "env-model");
        assert_eq!(cfg2.max_turns, Some(99));

        match original_model {
            Some(v) => std::env::set_var("KERVAN_MODEL", v),
            None => std::env::remove_var("KERVAN_MODEL"),
        }
        match original_turns {
            Some(v) => std::env::set_var("KERVAN_MAX_TURNS", v),
            None => std::env::remove_var("KERVAN_MAX_TURNS"),
        }
    }

    #[test]
    fn config_set_live_state_reapplies_workspace_and_env_overrides() {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().unwrap();
        let workspace_dir = dir.path().join("workspace");
        std::fs::create_dir_all(workspace_dir.join(".kervan")).unwrap();
        std::fs::write(
            workspace_dir.join(".kervan").join("config.json"),
            r#"{"model":"workspace-model","max_turns":7}"#,
        )
        .unwrap();

        let original = std::env::var("KERVAN_MODEL").ok();
        std::env::remove_var("KERVAN_MODEL");

        // `scm_config_set` installs raw disk config + mutation as live state;
        // re-applying the tiers must restore the effective values (#545).
        let mut live = KervanConfig {
            model: "disk-model".to_string(),
            max_turns: Some(25),
            ..Default::default()
        };
        apply_project_and_env_overrides(&mut live, Some(&workspace_dir));
        assert_eq!(live.model, "workspace-model");
        assert_eq!(live.max_turns, Some(7));

        match original {
            Some(v) => std::env::set_var("KERVAN_MODEL", v),
            None => std::env::remove_var("KERVAN_MODEL"),
        }
    }

    #[test]
    fn test_round_trip() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());

        let mut original = KervanConfig {
            model: "claude-opus-4-20250514".to_string(),
            fallback_models: vec![
                "claude-sonnet-4-20250514".to_string(),
                "claude-3-5-haiku-20241022".to_string(),
            ],
            max_retries_per_model: 3,
            api_type: "anthropic".to_string(),
            max_turns: Some(25),
            max_budget_usd: Some(2.5),
            max_tokens: 8192,
            bash_max_timeout_ms: 450_000,
            max_parallel_tools: 4,
            micro_compact_min_age_secs: 3_600,
            micro_compact_min_chars: 500,
            telemetry_enabled: false,
            mcp_enabled: false,
            mcp_startup_timeout_secs: 5,
            mcp_call_timeout_secs: 60,
            mcp_max_restarts: 3,
            mcp_deferred_tools: false,
            openai_base_url: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            tool_output_threshold_chars: 200_000,
            model_profiles: HashMap::new(),
            primary_profile: None,
            fallback_profiles: Vec::new(),
            teams: TeamsConfig::default(),
            catalog: CatalogConfig::default(),
            wake: WakeConfig::default(),
            extra: {
                let mut m = HashMap::new();
                m.insert(
                    "custom_key".to_string(),
                    Value::String("custom_value".to_string()),
                );
                m
            },
            ..KervanConfig::default()
        };

        save_config_to(&original, &path).unwrap();
        let loaded = load_config_from(&path);
        // normalize_profiles runs during load_config_from, so normalize original too
        normalize_profiles(&mut original);
        assert_eq!(original, loaded);
    }

    #[test]
    fn test_fixtures_config_default_off_and_roundtrip() {
        // v1 (24D D1a): fixture loop is OFF until pilots land.
        let config = KervanConfig::default();
        assert!(!config.fixtures.enabled);
        assert!(config.fixtures.dir.is_none());

        // Section parses from JSON and drives the knobs.
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());
        std::fs::write(
            &path,
            r#"{"fixtures":{"enabled":true,"dir":"/tmp/fixture-pilots"}}"#,
        )
        .unwrap();
        let loaded = load_config_from(&path);
        assert!(loaded.fixtures.enabled);
        assert_eq!(loaded.fixtures.dir.as_deref(), Some("/tmp/fixture-pilots"));

        // Roundtrip preserves the section (same idiom as the teams test).
        let original = KervanConfig {
            fixtures: FixturesConfig {
                enabled: true,
                dir: Some("/tmp/fixture-pilots".to_string()),
            },
            ..Default::default()
        };
        save_config_to(&original, &path).unwrap();
        let loaded = load_config_from(&path);
        assert_eq!(original.fixtures, loaded.fixtures);
    }

    #[test]
    fn test_auto_migrate_old_format() {
        let dir = TempDir::new().unwrap();
        let path = config_in(dir.path());

        // Old-format config: only model + fallback_models (no model_profiles)
        std::fs::write(
            &path,
            r#"{
            "model": "claude-sonnet-4-20250514",
            "fallback_models": ["claude-3-5-haiku-20241022", "claude-opus-4-20250514"],
            "api_type": "anthropic",
            "context_window": 200000
        }"#,
        )
        .unwrap();

        let config = load_config_from(&path);

        // primary_profile should be set
        assert_eq!(config.primary_profile.as_deref(), Some("primary"));

        // model_profiles should contain "primary" + 2 fallbacks
        assert_eq!(config.model_profiles.len(), 3);
        assert!(config.model_profiles.contains_key("primary"));
        assert!(config.model_profiles.contains_key("fallback_0"));
        assert!(config.model_profiles.contains_key("fallback_1"));

        // fallback_profiles should list the fallback names
        assert_eq!(config.fallback_profiles, vec!["fallback_0", "fallback_1"]);

        // Primary profile should carry the model name
        let primary = config.model_profiles.get("primary").unwrap();
        assert_eq!(primary.model, "claude-sonnet-4-20250514");
        assert_eq!(primary.api_type, "anthropic");
        assert_eq!(primary.context_window, 200_000);

        // Fallback profiles should inherit api_type from primary
        let fb0 = config.model_profiles.get("fallback_0").unwrap();
        assert_eq!(fb0.model, "claude-3-5-haiku-20241022");
        assert_eq!(fb0.api_type, "anthropic");

        let fb1 = config.model_profiles.get("fallback_1").unwrap();
        assert_eq!(fb1.model, "claude-opus-4-20250514");
        assert_eq!(fb1.api_type, "anthropic");
    }

    #[test]
    fn test_invalid_path_is_directory() {
        let dir = TempDir::new().unwrap();
        // Path points to a directory, not a file. std::fs::read_to_string will fail with EISDIR/permission error.
        let path = dir.path();

        let config = load_config_from(path);
        let mut expected = KervanConfig::default();
        normalize_profiles(&mut expected);
        sync_profiles_to_legacy(&mut expected);
        assert_eq!(config, expected);
    }

    #[test]
    fn test_invalid_path_unwritable_parent() {
        let dir = TempDir::new().unwrap();
        let dummy_file = dir.path().join("dummy_file");
        std::fs::write(&dummy_file, "content").unwrap();

        // Path is inside dummy_file (which is a file, not a directory)
        let invalid_path = dummy_file.join("config.json");

        // std::fs::read_to_string will return NotFound or NotADirectory depending on OS,
        // and attempting to create/save default config will fail.
        let config = load_config_from(&invalid_path);
        let mut expected = KervanConfig::default();
        normalize_profiles(&mut expected);
        sync_profiles_to_legacy(&mut expected);
        assert_eq!(config, expected);
    }

    #[test]
    fn save_config_is_atomic_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join("kervan-config-atomic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let mut cfg = KervanConfig::default();
        cfg.extra.insert(
            "permissions".to_string(),
            serde_json::json!({"mode": "Default", "always_allow_rules": {"user": []}}),
        );
        cfg.save_to(&path).expect("save succeeds");
        cfg.save_to(&path).expect("re-save succeeds");

        // The temp file must be renamed away, never left behind.
        assert!(!dir.join("config.json.tmp").exists());
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk["permissions"]["mode"], "Default");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Serializes tests that write the process-global atomic knobs; parallel
    /// test threads would otherwise observe each other's writes mid-assert
    /// (observed: 12 vs the clamped floor 1 under --test-threads=2).
    pub(crate) static KNOB_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Restores the process-global atomic knobs on drop, including when an
    /// assertion panics.
    ///
    /// Leaving `max_parallel_tools` at a test's value makes the next reader
    /// order-dependent: `test_reload_config_from_path` asserts it is 24 through
    /// `reload_config_from_path`, while
    /// `test_apply_config_mutation_allowlist_and_atomics` sets 12 through
    /// `apply_config_mutation`.
    pub(crate) struct KnobGuard {
        output_threshold: usize,
        bash_timeout_ms: u64,
        parallel_tools: usize,
    }

    impl KnobGuard {
        pub(crate) fn capture() -> Self {
            Self {
                output_threshold: tool_output_threshold(),
                bash_timeout_ms: bash_max_timeout_ms(),
                parallel_tools: max_parallel_tools(),
            }
        }
    }

    impl Drop for KnobGuard {
        fn drop(&mut self) {
            set_tool_output_threshold(self.output_threshold);
            set_bash_max_timeout_ms(self.bash_timeout_ms);
            set_max_parallel_tools(self.parallel_tools);
        }
    }

    /// Restores the process-global `bash_env_allowlist` on drop, including when
    /// an assertion panics. A manual restore at the end of a test is skipped on
    /// panic, which leaves a widened allowlist installed for every later test in
    /// the same process (observed as order-dependence between the config knob
    /// tests and `bash_tool`'s `env_allowlist_gaps` readers).
    ///
    /// It restores the value it captured, not an empty list: resetting to empty
    /// would itself clobber a caller that legitimately had entries installed,
    /// turning a guard into a second source of order-dependence.
    pub(crate) struct EnvAllowlistGuard {
        previous: Vec<String>,
    }

    impl EnvAllowlistGuard {
        pub(crate) fn capture() -> Self {
            Self {
                previous: super::bash_env_allowlist_extra(),
            }
        }
    }

    impl Drop for EnvAllowlistGuard {
        fn drop(&mut self) {
            set_bash_env_allowlist(self.previous.clone());
        }
    }

    #[test]
    fn test_atomic_knob_setters_and_readers() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        set_tool_output_threshold(123_456);
        assert_eq!(tool_output_threshold(), 123_456);

        set_bash_max_timeout_ms(999_000);
        assert_eq!(bash_max_timeout_ms(), 999_000);

        set_max_parallel_tools(16);
        assert_eq!(max_parallel_tools(), 16);

        // Clamping 0 to 1
        set_max_parallel_tools(0);
        assert_eq!(max_parallel_tools(), 1);
    }

    #[test]
    fn test_bash_env_allowlist_is_privileged_and_hot_applied() {
        // Same process-global as the atomic knobs, so take the same lock, and
        // restore through a guard so a panic cannot leak a widened allowlist
        // into later tests.
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Capture before clearing: the guard must put back whatever the process
        // had, not unconditionally empty.
        let _restore = EnvAllowlistGuard::capture();
        set_bash_env_allowlist(Vec::new());
        let mut cfg = KervanConfig::default();

        // It widens what a child process can see, so an agent-driven silent
        // change is refused: --confirm is required.
        assert!(matches!(
            apply_config_mutation(
                &mut cfg,
                "bash_env_allowlist",
                serde_json::json!(["MY_BUILD_FLAG"]),
                false
            ),
            Err(ConfigMutationError::ConfirmationRequired(_))
        ));
        assert!(bash_env_allowlist_extra().is_empty());

        let res = apply_config_mutation(
            &mut cfg,
            "bash_env_allowlist",
            serde_json::json!(["MY_BUILD_FLAG"]),
            true,
        )
        .expect("privileged mutation with confirm must succeed");
        assert_eq!(res, serde_json::json!(["MY_BUILD_FLAG"]));

        // Applied to the process-wide allowlist without a reload or restart.
        assert_eq!(
            bash_env_allowlist_extra(),
            vec!["MY_BUILD_FLAG".to_string()]
        );

        // Restore process-global state for the rest of the suite.
        set_bash_env_allowlist(Vec::new());
        assert!(bash_env_allowlist_extra().is_empty());
    }

    #[test]
    fn test_bash_env_allowlist_names_that_can_never_apply_are_reported() {
        // Ordinary build variables are applicable, so nothing is reported.
        assert_eq!(
            ignored_bash_env_allowlist_names(&["CFLAGS".to_string(), "RUSTFLAGS".to_string()]),
            Vec::<String>::new()
        );
        // Both denylists are enforced by `allowed_child_env`, so both must be
        // reported: loader/shell-injection names, and credential names (a
        // configured `KUBECONFIG` is as inert as a configured `LD_PRELOAD`).
        assert_eq!(
            ignored_bash_env_allowlist_names(&[
                "CFLAGS".to_string(),
                "LD_PRELOAD".to_string(),
                "BASH_ENV".to_string(),
                "KUBECONFIG".to_string(),
            ]),
            vec![
                "LD_PRELOAD".to_string(),
                "BASH_ENV".to_string(),
                "KUBECONFIG".to_string()
            ]
        );
    }

    // NOTE: an earlier revision dropped this attribute while inserting the test
    // above it, which silently disabled the whole 131-line body below (the
    // compiler reported only "function is never used").
    #[test]
    fn test_apply_config_mutation_allowlist_and_atomics() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        let mut cfg = KervanConfig::default();

        // Mutating max_parallel_tools updates cfg and atomic
        let res =
            apply_config_mutation(&mut cfg, "max_parallel_tools", serde_json::json!(12), false);
        assert!(res.is_ok());
        assert_eq!(cfg.max_parallel_tools, 12);
        assert_eq!(max_parallel_tools(), 12);

        // Mutating bash_max_timeout_ms
        let res = apply_config_mutation(
            &mut cfg,
            "bash_max_timeout_ms",
            serde_json::json!(750_000),
            false,
        );
        assert!(res.is_ok());
        assert_eq!(cfg.bash_max_timeout_ms, 750_000);
        assert_eq!(bash_max_timeout_ms(), 750_000);

        // String coercion
        let res = apply_config_mutation(
            &mut cfg,
            "tool_output_threshold_chars",
            serde_json::json!("150000"),
            false,
        );
        assert!(res.is_ok());
        assert_eq!(cfg.tool_output_threshold_chars, 150_000);
        assert_eq!(tool_output_threshold(), 150_000);

        // Unknown key rejected
        let res = apply_config_mutation(
            &mut cfg,
            "invalid_unknown_key",
            serde_json::json!(42),
            false,
        );
        assert_eq!(
            res,
            Err(ConfigMutationError::UnknownKey(
                "invalid_unknown_key".into()
            ))
        );

        // Secret key rejected
        let res = apply_config_mutation(&mut cfg, "api_key", serde_json::json!("sk-test"), false);
        assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));

        let res = apply_config_mutation(
            &mut cfg,
            "gateways.telegram.token",
            serde_json::json!("tok"),
            true,
        );
        assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));

        // Privileged key requires confirm: true
        let res = apply_config_mutation(
            &mut cfg,
            "network.api_timeout_secs",
            serde_json::json!(45),
            false,
        );
        assert_eq!(
            res,
            Err(ConfigMutationError::ConfirmationRequired(
                "network.api_timeout_secs".into()
            ))
        );

        let res = apply_config_mutation(
            &mut cfg,
            "network.api_timeout_secs",
            serde_json::json!(45),
            true,
        );
        assert!(res.is_ok());
        assert_eq!(cfg.network.api_timeout_secs, 45);
    }

    #[test]
    fn test_reload_config_from_path() {
        // `reload_config_from_path` writes the same atomics the knob tests do,
        // so it has to hold the same lock and restore what it changed.
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.json");

        let initial = KervanConfig {
            model: "initial-model".to_string(),
            ..Default::default()
        };
        initial.save_to(&path).unwrap();

        let mut running = initial.clone();
        assert_eq!(running.model, "initial-model");

        // Manually edit file on disk
        let mut disk_edited = initial.clone();
        disk_edited.model = "reloaded-model".to_string();
        disk_edited.max_parallel_tools = 24;
        disk_edited.save_to(&path).unwrap();

        let outcome = reload_config_from_path(&mut running, &path).unwrap();
        assert!(outcome.non_reloadable_ignored.is_empty());
        assert_eq!(running.model, "reloaded-model");
        assert_eq!(running.max_parallel_tools, 24);
        assert_eq!(max_parallel_tools(), 24);

        // Non-reloadable field ignored
        let mut disk_edited2 = running.clone();
        disk_edited2.openai_base_url = Some("https://new.url".to_string());
        disk_edited2.save_to(&path).unwrap();

        let outcome2 = reload_config_from_path(&mut running, &path).unwrap();
        assert!(!outcome2.non_reloadable_ignored.is_empty());
        // running preserves initial openai_base_url (None)
        assert_eq!(running.openai_base_url, None);

        // Corrupt file on disk is rejected without corrupting running state
        std::fs::write(&path, "{ invalid json").unwrap();
        let err = reload_config_from_path(&mut running, &path);
        assert!(matches!(err, Err(ConfigReloadError::InvalidJson(_))));
        assert_eq!(running.model, "reloaded-model");
    }

    #[test]
    fn camel_case_secret_leaves_fail_closed() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        // Issue #181 pin: the secret gate keys on a lowercase contains(), so
        // the camelCase spellings the TS gateway loader reads are refused
        // exactly like their snake_case sources — verified by inspection
        // during #179's re-review, now pinned.
        let mut cfg = KervanConfig::default();
        let res = apply_config_mutation(
            &mut cfg,
            "gateways.feishu.appSecret",
            serde_json::json!("x"),
            true,
        );
        assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));
    }

    #[test]
    fn string_coercion_retry_lands_on_the_normalized_leaf() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        // Issue #181 pin: a string value on a renamed numeric leaf takes the
        // coercion retry AND the normalized (camelCase) JSON path — the
        // mutation succeeds instead of failing on the uncoercible string,
        // and the live struct carries the coerced number.
        let mut cfg = KervanConfig::default();
        let res = apply_config_mutation(
            &mut cfg,
            "gateways.whatsapp.max_queue_size",
            serde_json::json!("77"),
            false,
        );
        assert!(res.is_ok(), "coercion retry must succeed: {res:?}");
        assert_eq!(cfg.gateways.whatsapp.max_queue_size, 77);
    }

    #[test]
    fn odd_cased_gateway_leaf_normalizes_to_the_serialized_spelling() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        // Issue #181: `DM_POLICY` (odd casing) used to skip the rename table
        // and land verbatim — serde ignored the unknown field, so the
        // mutation was a silent no-op. The case-insensitive leaf lookup
        // normalizes it onto `dmPolicy`.
        let mut cfg = KervanConfig::default();
        assert_eq!(cfg.gateways.whatsapp.dm_policy, "allow");
        assert_eq!(cfg.gateways.whatsapp.group_policy, "ignore");
        let res = apply_config_mutation(
            &mut cfg,
            "gateways.whatsapp.DM_POLICY",
            serde_json::json!("deny_all"),
            false,
        );
        assert!(res.is_ok(), "odd-cased leaf must mutate cleanly: {res:?}");
        assert_eq!(cfg.gateways.whatsapp.dm_policy, "deny_all");
    }

    #[test]
    fn env_home_dirs_are_trimmed_and_blank_rejected() {
        // Issue #181: the Rust side matches the TS `kervanHome()` helper —
        // a whitespace-padded KERVAN_HOME resolves to the same root, and a
        // blank one falls through instead of forking a hidden config root.
        assert_eq!(
            normalized_env_dir(Some("  /tmp/home  ".to_string())),
            Some("/tmp/home".to_string())
        );
        assert_eq!(normalized_env_dir(Some("   ".to_string())), None);
        assert_eq!(normalized_env_dir(Some(String::new())), None);
        assert_eq!(normalized_env_dir(None), None);
    }

    /// #334 (policy B): the whole `trust_gate` section is global-only.
    ///
    /// `allow_skill_scripts` widens the execution surface inside a read-only
    /// trusted scope, so a repo-local `<cwd>/.kervan/config.json` must never
    /// be able to enable it. Asserted at the SSOT allowlist, and defensively
    /// over every key so a future `trust_gate.*` addition cannot leak in
    /// through the `teams`/`catalog`-style section walk either.
    #[test]
    fn trust_gate_keys_are_not_project_overridable() {
        assert!(!PROJECT_OVERRIDABLE_KEYS.contains(&"trust_gate.allow_skill_scripts"));
        for key in PROJECT_OVERRIDABLE_KEYS {
            assert!(
                !key.starts_with("trust_gate."),
                "no trust_gate key may be project-overridable: {key}"
            );
        }
    }

    #[test]
    fn debug_masks_all_credential_bearing_config_structs() {
        let profile_secret = "sk-sentinel-profile-key-991";
        let tg_secret = "tg-sentinel-bot-token-992";
        let feishu_secret = "feishu-sentinel-app-secret-993";
        let web_secret = "web-sentinel-bearer-token-994";
        let search_secret = "brave-sentinel-api-key-995";
        let image_secret = "image-sentinel-api-key-996";

        let profile = ModelProfile {
            model: "test-model".to_string(),
            api_type: "anthropic".to_string(),
            api_key: Some(profile_secret.to_string()),
            base_url: None,
            unit_price: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            max_retries_per_model: 2,
        };
        let telegram = TelegramConfig {
            token: Some(tg_secret.to_string()),
            ..Default::default()
        };
        let feishu = FeishuConfig {
            app_id: Some("cli_abc".to_string()),
            app_secret: Some(feishu_secret.to_string()),
            ..Default::default()
        };
        let web = WebConfig {
            token: Some(web_secret.to_string()),
            ..Default::default()
        };
        let search = SearchConfig {
            brave_api_key: Some(search_secret.to_string()),
            ..Default::default()
        };
        let image = ImageConfig {
            api_key: Some(image_secret.to_string()),
            ..Default::default()
        };

        let mut cfg = KervanConfig::default();
        cfg.model_profiles
            .insert("primary".to_string(), profile.clone());
        cfg.telegram = Some(telegram.clone());
        cfg.feishu = Some(feishu.clone());
        cfg.web = Some(web.clone());
        cfg.search = search.clone();
        cfg.image = image.clone();

        let outputs = [
            format!("{profile:?}"),
            format!("{telegram:?}"),
            format!("{feishu:?}"),
            format!("{web:?}"),
            format!("{search:?}"),
            format!("{image:?}"),
            format!("{cfg:?}"),
        ];
        let secrets = [
            profile_secret,
            tg_secret,
            feishu_secret,
            web_secret,
            search_secret,
            image_secret,
        ];

        for out in &outputs {
            assert!(
                out.contains("[REDACTED_SECRET]"),
                "expected [REDACTED_SECRET] in debug output: {out}"
            );
            for secret in secrets {
                assert!(
                    !out.contains(secret),
                    "credential leaked in debug output: {secret} in {out}"
                );
            }
        }

        let empty_profile = ModelProfile {
            api_key: None,
            ..profile
        };
        let empty_dbg = format!("{empty_profile:?}");
        assert!(empty_dbg.contains("api_key: None"));
    }

    // ── Issue #420: profile->legacy sync must run on EVERY live-config path ──

    /// `config reload` applies profile edits: a profiles-only file (no
    /// top-level "model") must move the live legacy fields onto the primary
    /// profile's values — not leave them stale (profiles-only edit inert) nor
    /// reset them to the serde defaults (hardcoded model).
    #[test]
    fn reload_applies_profiles_only_edit() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.json");

        // Running daemon state: legacy model "old-model" (no profiles).
        let initial = KervanConfig {
            model: "old-model".to_string(),
            ..Default::default()
        };
        initial.save_to(&path).unwrap();
        let mut running = initial.clone();

        // Profiles-only on-disk edit: primary profile carries a new model; the
        // file has NO top-level "model" field.
        let profiles_only = serde_json::json!({
            "model_profiles": {
                "primary": {
                    "model": "new-model",
                    "api_type": "anthropic",
                    "context_window": 200_000,
                    "max_retries_per_model": 5
                }
            },
            "primary_profile": "primary"
        });
        std::fs::write(&path, serde_json::to_string_pretty(&profiles_only).unwrap()).unwrap();

        let outcome = reload_config_from_path(&mut running, &path).unwrap();
        assert!(outcome.non_reloadable_ignored.is_empty());
        assert_eq!(
            running.model, "new-model",
            "profiles-only reload must sync the legacy model field"
        );
        assert_eq!(running.context_window, 200_000);
        assert_eq!(running.max_retries_per_model, 5);
    }

    /// `config.set primary_profile` switches the live legacy fields to the new
    /// profile's values, so the persisted file and the running state agree.
    #[test]
    fn mutation_of_primary_profile_syncs_legacy_fields() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        let mut cfg = KervanConfig::default();
        cfg.model_profiles.insert(
            "fast".to_string(),
            ModelProfile {
                model: "fast-model".to_string(),
                api_type: "anthropic".to_string(),
                api_key: None,
                base_url: None,
                context_window: 128_000,
                auto_compact_threshold_ratio: 0.8,
                max_retries_per_model: 1,
                unit_price: None,
            },
        );

        let res = apply_config_mutation(
            &mut cfg,
            "primary_profile",
            serde_json::json!("fast"),
            false,
        );
        assert!(
            res.is_ok(),
            "primary_profile mutation must succeed: {res:?}"
        );
        assert_eq!(cfg.primary_profile.as_deref(), Some("fast"));
        assert_eq!(
            cfg.model, "fast-model",
            "live legacy model must follow the new primary profile"
        );
        assert_eq!(cfg.context_window, 128_000);
        assert_eq!(cfg.max_retries_per_model, 1);
    }

    /// The bare `permissions` block key is settable via config.set (behind the
    /// privileged confirm gate, like `permissions.*` leaves).
    #[test]
    fn bare_permissions_key_is_allowed_and_privileged() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        assert!(is_allowed_config_key("permissions"));
        assert!(is_privileged_config_key("permissions"));

        let mut cfg = KervanConfig::default();
        let res = apply_config_mutation(&mut cfg, "permissions", serde_json::json!({}), true);
        assert!(res.is_ok(), "bare permissions block must mutate: {res:?}");
        assert!(cfg.permissions.is_some());
    }

    /// A legacy-key edit (`config.set model`) on a profiles-based config writes
    /// THROUGH to the active profile: the profile is the source of truth, so
    /// the profile→legacy sync in finalize_config must not silently undo the
    /// mutation — both representations end up agreeing.
    #[test]
    fn legacy_model_edit_writes_through_to_active_profile() {
        let _knobs = KNOB_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = KnobGuard::capture();
        let mut cfg = KervanConfig {
            primary_profile: Some("primary".to_string()),
            ..Default::default()
        };
        cfg.model_profiles.insert(
            "primary".to_string(),
            ModelProfile {
                model: "old-model".to_string(),
                api_type: "anthropic".to_string(),
                api_key: None,
                base_url: None,
                context_window: 200_000,
                auto_compact_threshold_ratio: 0.7,
                max_retries_per_model: 2,
                unit_price: None,
            },
        );

        let res =
            apply_config_mutation(&mut cfg, "model", serde_json::json!("edited-model"), false);
        assert!(res.is_ok(), "legacy model mutation must succeed: {res:?}");
        assert_eq!(cfg.model, "edited-model");
        assert_eq!(
            cfg.model_profiles.get("primary").unwrap().model,
            "edited-model",
            "legacy model edit must reach the active profile"
        );

        let res =
            apply_config_mutation(&mut cfg, "context_window", serde_json::json!(64_000), false);
        assert!(res.is_ok());
        assert_eq!(cfg.context_window, 64_000);
        assert_eq!(
            cfg.model_profiles.get("primary").unwrap().context_window,
            64_000
        );
    }
}

#[cfg(test)]
mod unknown_config_key_tests {
    use super::*;

    #[test]
    fn unknown_keys_are_collected_so_they_can_be_warned_about() {
        let config: KervanConfig = serde_json::from_str(r#"{"model": "m"}"#).unwrap();
        assert!(config.extra.is_empty());

        let config: KervanConfig =
            serde_json::from_str(r#"{"model": "m", "max_turns_typo": 5}"#).unwrap();
        assert!(config.extra.contains_key("max_turns_typo"));

        // Exercises the warning path; a misspelled security key must at least be
        // named on stderr rather than silently ignored (#457 finding 6).
        warn_unknown_config_keys(&config);
        warn_unknown_config_keys(&KervanConfig::default());
    }
}
