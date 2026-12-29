// SubagentTaskTool: Inbound Remote Sub-Agent Execution (Stream 0x05 receiver)
//
// Invariants:
// 1. Registered into the MeshWorker sandbox at daemon startup; executes
//   `subagent_task` meta-tool requests dispatched by remote team executors.
// 2. Cwd semantics: the caller's absolute project path is never reused as the
//   remote cwd. Execution runs in an ephemeral directory under the node's
//   configured sandbox base (`mesh.remote_worktree_base`); worktree-isolated
//   teams get a git worktree of the node's local clone of the same project
//   (matched by project slug), failing loudly when no local clone exists.
// 3. Spend honesty: token usage and cost reported back are the executing
//   run's authoritative totals, so the caller's team rollup reflects real spend.
// 4. The executing run is cancellable through the ToolContext abort signal,
//   which the stream router arms from inbound Stream 0x07 abort frames.

use crate::api::unified::UnifiedClient;
use crate::engine::catalog::NamingTemplateEngine;
use crate::engine::kit::HeadlessEngineKit;
use crate::engine::projects::ProjectRegistry;
use crate::engine::team::executor::{TeamError, TeamExecutor};
use crate::engine::team::policy::{default_max_turns, AgentPolicy, AgentResult};
use crate::engine::team::worktree::WorktreeManager;
use crate::tools::trait_def::{
    ExecutionLocality, JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

/// Everything the runner needs to execute one sub-agent locally.
#[derive(Clone)]
pub struct SubagentRunSpec {
    pub agent_id: String,
    pub prompt: String,
    pub role: Option<String>,
    pub team_task: Option<String>,
    pub model: String,
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub team_id: Option<String>,
    pub max_turns: u32,
    pub max_cost_usd: Option<f64>,
    pub max_tokens: Option<u64>,
    pub timeout_secs: Option<u64>,
    pub allowed_tools: HashSet<String>,
    pub denied_tools: HashSet<String>,
    pub locality: ExecutionLocality,
    pub caller_node_urn: Option<String>,
    /// Validated originating workspace trust scope (#1394), stamped onto the
    /// worker bridge kit for this run.
    pub trust_scope: crate::engine::trust::TrustScopeStatus,
}

/// Execution seam so the wire path is testable without an LLM backend.
#[async_trait]
pub trait SubagentRunner: Send + Sync {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError>;
}

/// Production runner delegating to the team executor's local agent loop.
pub struct ExecutorSubagentRunner {
    pub api_client: Arc<UnifiedClient>,
    pub kit: HeadlessEngineKit,
    pub tools: Vec<Arc<dyn Tool>>,
}

/// The canonical execution directory for a sandbox-scoped run, or `None`
/// when `cwd` cannot serve as a grant root. Fail closed, mirroring
/// `PermissionBridge::for_worktree_root`: an empty, missing, non-directory
/// or unresolvable path yields NO grant — never a lexical guess (an empty
/// grant entry would match every path via `Path::starts_with`).
fn sandbox_scoped_cwd(cwd: &std::path::Path) -> Option<PathBuf> {
    if cwd.as_os_str().is_empty() {
        return None;
    }
    let canonical = crate::platform::canonical::canonicalize_existing_prefix(cwd);
    let meta = std::fs::metadata(&canonical).ok()?;
    meta.is_dir().then_some(canonical)
}

/// Derive a sandbox-scoped `HeadlessEngineKit`: the bridge's read/write
/// grant cells are replaced with fresh cells holding ONLY the validated
/// execution `cwd` (empty when `cwd` is not a usable directory — fail
/// closed), and `worktree_root` names that same root. The validated
/// originating `trust_scope` (#1394) is stamped on the clone so
/// `Trusted(ReadOnly)` enforces read-only on the worker bridge. Host-wide
/// grants (`~/.kervan`, OS temp, `additional_write_dirs`) are stripped at the
/// bridge layer; the six built-in path tools additionally get fresh scoped
/// cells via [`scoped_tools_for_cwd`], because they captured the host-wide
/// `Arc`s at registry build and check them internally on every call —
/// including the executor's permission-Allow fast path, which never
/// consults bridge grants. A tool that declares out-of-cwd boundary access
/// without opting into rebinding is dropped with a warning; other unrecognized
/// file-access-shaped tools are logged and kept (#1399).
fn sandbox_kit_for_cwd(
    kit: &HeadlessEngineKit,
    cwd: &std::path::Path,
    trust_scope: crate::engine::trust::TrustScopeStatus,
) -> HeadlessEngineKit {
    let mut scoped_kit = kit.clone();
    if let Some(ref bridge) = kit.permission {
        let scoped_cwd = sandbox_scoped_cwd(cwd);
        let mut scoped_bridge = bridge.clone();
        scoped_bridge.granted_dirs = Arc::new(std::sync::RwLock::new(
            scoped_cwd.clone().into_iter().collect(),
        ));
        scoped_bridge.granted_write_dirs = Arc::new(std::sync::RwLock::new(
            scoped_cwd.clone().into_iter().collect(),
        ));
        scoped_bridge.worktree_root = scoped_cwd;
        scoped_bridge.interactive = false;
        scoped_bridge.trust_scope = trust_scope;
        scoped_kit.permission = Some(scoped_bridge);
    }
    scoped_kit
}

/// Normalized input field-name hints that signal filesystem access. Used ONLY
/// for a diagnostic log on runner tools that did not opt into
/// [`Tool::with_scoped_grants`], never to identify or substitute a tool by
/// name, and never to drop a tool solely on schema shape.
const PATH_FIELD_HINTS: &[&str] = &[
    "path",
    "filename",
    "directory",
    "dir",
    "folder",
    "root",
    "cwd",
    "uri",
    "src",
];

/// Case- and camelCase-aware match without allocating per hint:
/// `file_path`, `filePath`, `filepath` and `targetDirectory` all normalize.
fn is_path_field(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect();
    PATH_FIELD_HINTS
        .iter()
        .any(|hint| normalized == *hint || normalized.ends_with(hint))
}

/// A path guaranteed outside `cwd` for probing `Tool::boundary_target`, or
/// `None` when `cwd` is unusable or has no parent (filesystem root).
fn sandbox_probe_outside(cwd: &std::path::Path) -> Option<PathBuf> {
    let canonical = sandbox_scoped_cwd(cwd)?;
    let outside = canonical.parent()?.join("kervan-sandbox-boundary-probe");
    (!outside.starts_with(&canonical)).then_some(outside)
}

/// What a tool that did not opt into [`Tool::with_scoped_grants`] looks like
/// from the sandbox boundary's point of view.
enum UnscopedToolShape {
    /// Declares an out-of-cwd boundary target without rebinding; must be
    /// dropped so it cannot keep host-wide grants on the Allow fast path.
    UnboundBoundary,
    /// Path-like input schema but no declared boundary target; log and keep,
    /// since non-file builtins (`CatalogTool.path`, `ProjectTool.cwd`) and MCP
    /// tools share such field names without holding captured boundary grants.
    PathShaped,
    /// No filesystem signal; keep silently.
    Plain,
}

/// Classify a tool that lacks grant rebinding. `boundary_target` is the
/// authoritative declaration of out-of-cwd access, so probe it with EVERY
/// schema field set to a synthetic out-of-cwd path — custom tools may name
/// their path field anything (`filePath`, `uri`, `src`, ...). Schema field
/// names alone only drive the diagnostic log, never a drop.
fn unscoped_tool_shape(tool: &dyn Tool, cwd: &std::path::Path) -> UnscopedToolShape {
    let Some(properties) = tool.input_schema().properties else {
        return UnscopedToolShape::Plain;
    };
    let Some(obj) = properties.as_object() else {
        return UnscopedToolShape::Plain;
    };
    if let Some(outside) = sandbox_probe_outside(cwd) {
        let mut probe = serde_json::Map::new();
        for key in obj.keys() {
            probe.insert(key.clone(), serde_json::json!(outside));
        }
        if !probe.is_empty()
            && tool
                .boundary_target(&serde_json::Value::Object(probe), cwd)
                .is_some()
        {
            return UnscopedToolShape::UnboundBoundary;
        }
    }
    if obj.keys().any(|k| is_path_field(k)) {
        return UnscopedToolShape::PathShaped;
    }
    UnscopedToolShape::Plain
}

/// Rebuild tools that opt into [`Tool::with_scoped_grants`] with fresh grant
/// cells scoped to the validated execution `cwd`, leaving non-file tools'
/// `Arc`s untouched. These tools captured the daemon-wide granted-dir `Arc`s
/// at registry build (`startup::registry`) and consult them inside `call`, so
/// scoping only the permission bridge leaves the executor's Allow fast path —
/// and the direct read-only path — reading host-wide grants. Capability, not
/// name/alias, identifies rebuildable tools: an MCP or custom tool mimicking
/// a builtin name is never replaced by a builtin. A tool that declares
/// out-of-cwd boundary access without opting into rebinding is dropped with a
/// warning; other file-access-shaped tools are logged and kept. An unusable
/// `cwd` yields empty cells: rebuilt boundary tools then admit nothing beyond
/// `cwd` itself (which is empty, hence nothing).
fn scoped_tools_for_cwd(tools: &[Arc<dyn Tool>], cwd: &std::path::Path) -> Vec<Arc<dyn Tool>> {
    let scoped: Vec<PathBuf> = sandbox_scoped_cwd(cwd).into_iter().collect();
    let read_cell: crate::permissions::GrantedSearchDirs =
        Arc::new(std::sync::RwLock::new(scoped.clone()));
    let write_cell: crate::permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(scoped));
    tools
        .iter()
        .filter_map(|tool| {
            if let Some(rebuilt) =
                tool.with_scoped_grants(Arc::clone(&read_cell), Arc::clone(&write_cell))
            {
                return Some(rebuilt);
            }
            match unscoped_tool_shape(tool.as_ref(), cwd) {
                UnscopedToolShape::UnboundBoundary => {
                    tracing::warn!(
                        tool = %tool.name(),
                        "remote runner dropped unscoped file-boundary tool: it declares outside-cwd access without grant rebinding"
                    );
                    None
                }
                UnscopedToolShape::PathShaped => {
                    tracing::debug!(
                        tool = %tool.name(),
                        "remote runner kept unrecognized file-access-shaped tool without grant rebinding"
                    );
                    Some(Arc::clone(tool))
                }
                UnscopedToolShape::Plain => Some(Arc::clone(tool)),
            }
        })
        .collect()
}

/// Build the executing run's `AgentPolicy` from the wire spec: caller tool
/// lists ride through verbatim, budget caps and the timeout default apply
/// as before.
fn agent_policy_for_spec(spec: &SubagentRunSpec) -> AgentPolicy {
    AgentPolicy {
        allowed_tools: spec.allowed_tools.clone(),
        denied_tools: spec.denied_tools.clone(),
        max_turns: spec.max_turns,
        max_cost_usd: spec.max_cost_usd,
        max_tokens: spec.max_tokens,
        timeout_secs: spec
            .timeout_secs
            .unwrap_or_else(default_remote_timeout_secs),
    }
}

/// Parse the `trust_scope` field validated and canonicalized by the inbound
/// mesh router (#1394). Absence clamps to `Trusted(ReadOnly)` so a direct or
/// legacy caller never gets an implicit unchecked mutating grant; a malformed
/// claim is refused rather than coerced.
fn parse_trust_scope(input: &Value) -> Result<crate::engine::trust::TrustScopeStatus, ToolError> {
    match input.get("trust_scope") {
        None | Some(Value::Null) => Ok(crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        )),
        Some(Value::String(raw)) => crate::engine::trust::TrustScopeStatus::from_wire_str(raw)
            .ok_or_else(|| ToolError::Refused(format!("invalid 'trust_scope' value '{raw}'"))),
        Some(other) => Err(ToolError::Refused(format!(
            "invalid 'trust_scope' value {other}"
        ))),
    }
}

fn parse_tool_name_set(input: &Value, key: &str) -> HashSet<String> {
    input
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl SubagentRunner for ExecutorSubagentRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        let policy = agent_policy_for_spec(&spec);
        let scoped_kit = sandbox_kit_for_cwd(&self.kit, &spec.cwd, spec.trust_scope);
        let scoped_tools = scoped_tools_for_cwd(&self.tools, &spec.cwd);
        TeamExecutor::execute_single_agent(
            self.api_client.clone(),
            scoped_tools,
            spec.cwd,
            spec.model,
            spec.prompt,
            abort_rx,
            Some(policy),
            spec.agent_id,
            scoped_kit,
            spec.role,
            spec.team_task,
            spec.session_id,
            spec.team_id,
            None,
            // Inbound remote dispatch runs on the executing node without the
            // caller team's ledger; budget caps ride the per-agent policy.
            None,
            spec.locality,
            spec.caller_node_urn,
        )
        .await
    }
}

/// Inbound remote sub-agent execution tool running inside the MeshWorker sandbox.
pub struct SubagentTaskTool {
    runner: Arc<dyn SubagentRunner>,
    project_registry: Option<Arc<ProjectRegistry>>,
}

impl SubagentTaskTool {
    /// Creates the tool with the production runner.
    pub fn new(
        api_client: Arc<UnifiedClient>,
        kit: HeadlessEngineKit,
        tools: Vec<Arc<dyn Tool>>,
        project_registry: Option<Arc<ProjectRegistry>>,
    ) -> Self {
        Self {
            runner: Arc::new(ExecutorSubagentRunner {
                api_client,
                kit,
                tools,
            }),
            project_registry,
        }
    }

    /// Creates the tool with an injected runner (hermetic tests).
    pub fn with_runner(
        runner: Arc<dyn SubagentRunner>,
        project_registry: Option<Arc<ProjectRegistry>>,
    ) -> Self {
        Self {
            runner,
            project_registry,
        }
    }

    /// Resolves the executing node's local checkout of the caller's project by
    /// slug. Only projects registered on this node are candidates, and only a
    /// git repository qualifies for worktree-isolated execution.
    async fn resolve_local_repo_root(&self, project_slug: &str) -> Result<PathBuf, ToolError> {
        let registry = self.project_registry.as_ref().ok_or_else(|| {
            ToolError::ExecutionFailed(
                "no project registry on this node: cannot resolve a local checkout for worktree-isolated remote execution"
                    .to_string(),
            )
        })?;
        for entry in registry.list().await {
            let cwd = PathBuf::from(&entry.cwd);
            let slug = NamingTemplateEngine::detect_project_slug(&cwd).await;
            if slug.eq_ignore_ascii_case(project_slug) && WorktreeManager::is_git_repo(&cwd).await {
                return Ok(cwd);
            }
        }
        Err(ToolError::ExecutionFailed(format!(
            "no local git checkout of project '{project_slug}' is registered on this node; \
             worktree-isolated remote execution requires the executing host to hold a clone"
        )))
    }
}

fn default_remote_timeout_secs() -> u64 {
    crate::engine::team::policy::default_timeout_secs()
}

#[async_trait]
impl Tool for SubagentTaskTool {
    fn name(&self) -> &str {
        "subagent_task"
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            // Descriptive mirror of the wire contract the caller builds in
            // `remote_dispatch::dispatch` (Stream 0x05). Schema only — the
            // parser below stays tolerant: unknown/missing fields keep the
            // pre-schema behavior (serde-default shape, empty `deliverables`
            // = no publication).
            properties: Some(serde_json::json!({
                "agent_id": {
                    "type": "string",
                    "description": "Caller-side sub-agent identifier (used for sandbox dir naming, spend attribution, and feed events)."
                },
                "name": {
                    "type": "string",
                    "description": "Human-readable agent name (informational)."
                },
                "prompt": {
                    "type": "string",
                    "description": "Verbatim instructions for the sub-agent; falls back to 'task'/'team_task' when absent."
                },
                "task": {
                    "type": "string",
                    "description": "Task headline fallback used as instructions when 'prompt' is absent."
                },
                "team_task": {
                    "type": "string",
                    "description": "Overall team mission, recorded as the team_task context for this agent."
                },
                "role": {
                    "type": "string",
                    "description": "Role or title of the executing sub-agent."
                },
                "session_id": {
                    "type": "string",
                    "description": "Caller session id threaded into the executing run."
                },
                "team_id": {
                    "type": "string",
                    "description": "Caller team id threaded into the executing run and catalog registration."
                },
                "model": {
                    "type": "string",
                    "description": "Model the sub-agent must run on."
                },
                "cwd": {
                    "type": "string",
                    "description": "Informational caller path only — never reused as the remote cwd (sandbox base rules)."
                },
                "project_slug": {
                    "type": "string",
                    "description": "Caller project slug; empty slug skips CAS deliverable publication (the tenant gate could never resolve a slugless URN)."
                },
                "isolate_worktrees": {
                    "type": "boolean",
                    "description": "When true, execution materializes a git worktree of this node's local clone of 'project_slug' instead of an ephemeral sandbox dir."
                },
                "max_turns": {
                    "type": "integer",
                    "description": "Turn cap for the executing run."
                },
                "max_cost_usd": {
                    "type": "number",
                    "description": "Cost cap in USD for the executing run."
                },
                "max_tokens": {
                    "type": "integer",
                    "description": "Token cap for the executing run."
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "Wall-clock timeout in seconds for the executing run."
                },
                "allowed_tools": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional tool whitelist enforced on the executing sub-agent (empty/omitted = inherit all allowed tools)."
                },
                "denied_tools": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional tool blacklist enforced on the executing sub-agent (takes precedence over allowed_tools)."
                },
                "node_affinity": {
                    "type": "string",
                    "description": "Requested node (alias or URN) — informational on the executing side."
                },
                "required_capabilities": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Capability tags requested by the caller — informational on the executing side."
                },
                "deliverables": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Caller-declared deliverable paths RELATIVE to the execution dir. After the run, each existing file is published into this node's CAS store (worktree-contained, size-capped, sha-verified) and returned as a verified {path, urn, sha256} manifest riding the attested response. Missing or empty list = no publication."
                },
                "trust_scope": {
                    "type": "string",
                    "enum": ["unchecked", "read-only", "full"],
                    "description": "Originating workspace trust scope (#1394), validated against the pinned peer's tier/project gates at the worker. A missing field clamps to 'read-only' on the worker bridge; never an implicit mutating grant."
                }
            })),
            required: None,
            description: Some(
                "Executes a team sub-agent task on behalf of a remote Fleet Mesh peer. \
                 Internal transport tool; dispatched over Stream 0x05."
                    .to_string(),
            ),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn prompt(&self) -> String {
        "Internal Fleet Mesh transport tool: runs a sub-agent task for a remote \
         peer inside this node's sandbox. Not invoked directly by the model."
            .to_string()
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        // 1. Sandbox confinement: verify sandbox base is configured and accessible.
        if context.cwd.as_os_str().is_empty() {
            return Err(ToolError::ExecutionFailed(
                "no sandbox base configured (set mesh.remote_worktree_base); refusing remote sub-agent execution"
                    .to_string(),
            ));
        }
        if let Err(e) = crate::mesh::sandbox::ensure_sandbox_dir(&context.cwd) {
            return Err(ToolError::ExecutionFailed(format!(
                "failed to create sandbox base directory '{}' with mode 0700: {e}; refusing remote sub-agent execution",
                context.cwd.display()
            )));
        }

        // 2. Parse request fields: resolve instructions from prompt verbatim,
        // falling back to task headline with degradation logging if prompt is absent.
        let prompt_opt = input
            .get("prompt")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());

        let prompt = match prompt_opt {
            Some(p) => p.to_string(),
            None => {
                let fallback = input
                    .get("task")
                    .or_else(|| input.get("team_task"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty());
                match fallback {
                    Some(t) => {
                        crate::log_lifecycle!(
                            warn,
                            "[mesh-worker] WARNING: remote subagent_task received without 'prompt'; falling back to the task headline (degraded instructions)"
                        );
                        t.to_string()
                    }
                    None => {
                        return Err(ToolError::ExecutionFailed(
                            "subagent_task request is missing 'prompt', 'task', and 'team_task'"
                                .to_string(),
                        ));
                    }
                }
            }
        };
        let agent_id = input
            .get("agent_id")
            .and_then(|v| v.as_str())
            .unwrap_or("remote-agent")
            .to_string();
        let project_slug = input
            .get("project_slug")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let isolate = input
            .get("isolate_worktrees")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // 3. Resolve the ephemeral execution directory under the sandbox base.
        let unique = format!(
            "remote-{}-{}",
            WorktreeManager::sanitize_identifier(&agent_id),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mut worktree_branch: Option<String> = None;
        let exec_dir = if isolate {
            if project_slug.is_empty() {
                return Err(ToolError::ExecutionFailed(
                    "worktree-isolated remote execution requires 'project_slug'".to_string(),
                ));
            }
            let repo_root = self.resolve_local_repo_root(&project_slug).await?;
            let wt = WorktreeManager::create_worktree(&repo_root, &unique, "remote", None)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
            worktree_branch = Some(wt.branch_name);
            wt.path
        } else {
            let dir = context.cwd.join(&unique);
            tokio::fs::create_dir_all(&dir).await.map_err(|e| {
                ToolError::ExecutionFailed(format!("failed to create sandbox dir: {e}"))
            })?;
            dir
        };

        let trust_scope = parse_trust_scope(&input)?;

        // 4. Execute the sub-agent with the context's abort signal (armed by
        //    the stream router from inbound Stream 0x07 abort frames).
        let spec = SubagentRunSpec {
            agent_id: agent_id.clone(),
            prompt,
            role: input
                .get("role")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            team_task: input
                .get("team_task")
                .or_else(|| input.get("task"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            model: input
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            cwd: exec_dir.clone(),
            session_id: input
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            team_id: input
                .get("team_id")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            max_turns: input
                .get("max_turns")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .unwrap_or_else(default_max_turns),
            max_cost_usd: input.get("max_cost_usd").and_then(|v| v.as_f64()),
            max_tokens: input.get("max_tokens").and_then(|v| v.as_u64()),
            timeout_secs: input.get("timeout_secs").and_then(|v| v.as_u64()),
            allowed_tools: parse_tool_name_set(&input, "allowed_tools"),
            denied_tools: parse_tool_name_set(&input, "denied_tools"),
            locality: context.locality.clone(),
            caller_node_urn: context.caller_node_urn.clone(),
            trust_scope,
        };

        let abort_rx = (*context.abort_signal).clone();
        let run = self.runner.run(spec, abort_rx).await;

        // 5. Report honestly: real spend, real execution dir, real outcome.
        let mut data = serde_json::json!({
            "agent_id": agent_id,
            "execution_dir": exec_dir.to_string_lossy(),
        });
        if let Some(ref branch) = worktree_branch {
            data["worktree_branch"] = serde_json::json!(branch);
        }
        // Echo the caller's explicitly declared deliverable list so the
        // sandbox worker can publish those files into the node's CAS store
        // before attestation (issue #160 item 5). Missing or empty list:
        // no echo, no publication.
        let deliverables = crate::mesh::cas_publish::requested_deliverables(&input);
        if !deliverables.is_empty() {
            data["deliverables"] = serde_json::json!(deliverables);
        }
        match run {
            Ok(result) => {
                data["output"] = serde_json::json!(result.text.clone().unwrap_or_default());
                if let Some(ref usage) = result.usage {
                    data["input_tokens"] = serde_json::json!(usage.input_tokens);
                    data["output_tokens"] = serde_json::json!(usage.output_tokens);
                }
                data["cost_usd"] = serde_json::json!(result.cost_usd);
                Ok(ToolResult {
                    data,
                    is_error: !result.success,
                })
            }
            Err(e) => {
                data["output"] = serde_json::json!(e.message);
                Ok(ToolResult {
                    data,
                    is_error: true,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::query_engine::NoopProgressSender;
    use crate::tools::builtins::FileReadTool;
    use std::sync::Mutex as StdMutex;
    use tempfile::TempDir;

    struct StubRunner {
        seen: StdMutex<Option<SubagentRunSpec>>,
        result: AgentResult,
    }

    #[async_trait]
    impl SubagentRunner for StubRunner {
        async fn run(
            &self,
            spec: SubagentRunSpec,
            _abort_rx: watch::Receiver<bool>,
        ) -> Result<AgentResult, TeamError> {
            *self.seen.lock().unwrap() = Some(spec);
            Ok(self.result.clone())
        }
    }

    fn stub_tool(_dir: &TempDir, result: AgentResult) -> (SubagentTaskTool, Arc<StubRunner>) {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result,
        });
        (SubagentTaskTool::with_runner(runner.clone(), None), runner)
    }

    fn request_input() -> Value {
        serde_json::json!({
            "agent_id": "agent-1",
            "prompt": "build the widget",
            "model": "test-model",
            // Caller's absolute path: must never become the remote cwd.
            "cwd": "/caller-machine/home/proj",
            "session_id": "team-1-agent-1",
            "team_id": "team-1",
        })
    }

    #[tokio::test]
    async fn test_sandbox_confinement_and_honest_spend() {
        let sandbox = TempDir::new().unwrap();
        let mut result = AgentResult::success("agent-1", "widget built".to_string());
        result.usage = Some(crate::engine::team::policy::AgentUsage {
            input_tokens: 100,
            output_tokens: 20,
            cache_creation_tokens: None,
            cache_read_tokens: None,
        });
        result.cost_usd = 0.031;

        let (tool, runner) = stub_tool(&sandbox, result);
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let out = tool
            .call(request_input(), &ctx, &NoopProgressSender)
            .await
            .unwrap();

        assert!(!out.is_error);
        assert_eq!(out.data["output"], "widget built");
        assert_eq!(out.data["input_tokens"], 100);
        assert_eq!(out.data["output_tokens"], 20);
        assert_eq!(out.data["cost_usd"], 0.031);

        let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
        assert_eq!(seen.prompt, "build the widget");
        // Cwd semantics: execution under the sandbox base, never the caller path.
        assert!(
            seen.cwd.starts_with(sandbox.path()),
            "execution dir {:?} must be inside the sandbox {:?}",
            seen.cwd,
            sandbox.path()
        );
        assert_ne!(seen.cwd, PathBuf::from("/caller-machine/home/proj"));
    }

    #[tokio::test]
    async fn test_missing_sandbox_refuses_loudly() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "x".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner, None);
        let ctx = ToolContext::default(); // empty cwd = no sandbox
        let err = tool
            .call(request_input(), &ctx, &NoopProgressSender)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no sandbox base"));
    }

    #[tokio::test]
    async fn test_worktree_isolated_run_uses_local_clone() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("project-alpha");
        std::fs::create_dir_all(&repo_root).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.email=t@local",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(&repo_root)
                .status()
                .expect("git available");
            assert!(status.success());
        }

        let registry = Arc::new(ProjectRegistry::new_with_path(
            tmp.path().join("projects.json"),
        ));
        registry
            .register(repo_root.to_string_lossy().to_string(), "alpha".to_string())
            .await
            .unwrap();

        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "done".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner.clone(), Some(Arc::clone(&registry)));

        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-iso",
            "prompt": "isolated work",
            "model": "test-model",
            "project_slug": "project-alpha",
            "isolate_worktrees": true,
        });
        let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
        assert!(!out.is_error);
        assert!(out.data["worktree_branch"]
            .as_str()
            .unwrap()
            .starts_with("kervan/worktree/"));

        let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
        assert!(seen
            .cwd
            .starts_with(repo_root.join(".kervan").join("worktrees")));
        assert!(seen.cwd.join(".git").exists(), "worktree is a git checkout");
    }

    #[tokio::test]
    async fn test_worktree_isolated_without_local_clone_fails_loudly() {
        let tmp = TempDir::new().unwrap();
        let registry = Arc::new(ProjectRegistry::new_with_path(
            tmp.path().join("projects.json"),
        ));
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "x".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner, Some(registry));
        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-iso",
            "prompt": "isolated work",
            "model": "test-model",
            "project_slug": "ghost-project",
            "isolate_worktrees": true,
        });
        let err = tool
            .call(input, &ctx, &NoopProgressSender)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no local git checkout"));
    }

    #[tokio::test]
    async fn test_subagent_task_prompt_verbatim() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "ok".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner.clone(), None);
        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-v",
            "prompt": "port 8080, checksum abcdef123456, ordered steps 1..3",
            "task": "short headline",
            "model": "test-model",
        });
        let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
        assert!(!out.is_error);
        let seen = runner.seen.lock().unwrap().clone().unwrap();
        assert_eq!(
            seen.prompt,
            "port 8080, checksum abcdef123456, ordered steps 1..3"
        );
        assert_eq!(seen.team_task, Some("short headline".to_string()));
    }

    #[tokio::test]
    async fn test_subagent_task_fallback_to_task_headline() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "ok".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner.clone(), None);
        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-fallback",
            "task": "fallback headline instruction",
            "model": "test-model",
        });
        let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
        assert!(!out.is_error);
        let seen = runner.seen.lock().unwrap().clone().unwrap();
        assert_eq!(seen.prompt, "fallback headline instruction");
    }

    #[tokio::test]
    async fn test_subagent_task_missing_both_prompt_and_task_fails() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "ok".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner, None);
        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-empty",
            "model": "test-model",
        });
        let err = tool
            .call(input, &ctx, &NoopProgressSender)
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("missing 'prompt', 'task', and 'team_task'"));
    }

    /// Post-#219 alignment: the input schema must EXPOSE the deliverables
    /// contract (schema is the discoverability surface; the parser already
    /// carried the field). Pin both the field and its relative-path semantics.
    #[test]
    fn schema_exposes_deliverables_contract() {
        let schema = SubagentTaskTool::with_runner(
            Arc::new(StubRunner {
                seen: StdMutex::new(None),
                result: AgentResult::success("a", "x".to_string()),
            }),
            None,
        )
        .input_schema();
        let props = schema.properties.expect("schema must declare properties");
        let deliverables = props
            .get("deliverables")
            .expect("subagent_task schema must expose 'deliverables'");
        assert_eq!(
            deliverables["type"], "array",
            "deliverables is a list of relative paths"
        );
        let desc = deliverables["description"].as_str().unwrap_or_default();
        assert!(
            desc.contains("RELATIVE"),
            "paths are execution-dir relative"
        );
        assert!(
            desc.contains("no publication"),
            "empty/missing list must keep meaning no publication"
        );
        // The manifest shape the response returns must stay documented.
        assert!(desc.contains("{path, urn, sha256}"));
    }

    /// Issue #160 item 5: the caller's explicitly declared `deliverables`
    /// list is echoed into the result data so the sandbox worker can publish
    /// those files into the node's CAS store; an empty list stays absent.
    #[tokio::test]
    async fn test_subagent_task_echoes_deliverables_list() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "files built".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner, None);
        let sandbox = TempDir::new().unwrap();
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            ..Default::default()
        };

        let with_list = serde_json::json!({
            "agent_id": "agent-d",
            "prompt": "produce artifacts",
            "model": "test-model",
            "deliverables": ["out/a.md", "b.bin", 42, ""],
        });
        let out = tool
            .call(with_list, &ctx, &NoopProgressSender)
            .await
            .unwrap();
        assert_eq!(
            out.data["deliverables"],
            serde_json::json!(["out/a.md", "b.bin"]),
            "echo keeps the requested string paths, skipping non-strings"
        );

        let without_list = serde_json::json!({
            "agent_id": "agent-d",
            "prompt": "produce artifacts",
            "model": "test-model",
        });
        let out = tool
            .call(without_list, &ctx, &NoopProgressSender)
            .await
            .unwrap();
        assert!(
            out.data.get("deliverables").is_none(),
            "missing list = no publication signal"
        );
    }

    #[tokio::test]
    async fn test_subagent_task_propagates_tool_policy_and_locality() {
        let runner = Arc::new(StubRunner {
            seen: StdMutex::new(None),
            result: AgentResult::success("agent-1", "ok".to_string()),
        });
        let tool = SubagentTaskTool::with_runner(runner.clone(), None);
        let sandbox = TempDir::new().unwrap();
        let remote_locality = ExecutionLocality::Remote {
            node_urn: "urn:kervan:node:worker-1".to_string(),
            node_alias: "worker-1".to_string(),
            owner_pubkey_hex: "deadbeef".to_string(),
        };
        let ctx = ToolContext {
            cwd: sandbox.path().to_path_buf(),
            locality: remote_locality.clone(),
            caller_node_urn: Some("urn:kervan:node:caller-1".to_string()),
            ..Default::default()
        };
        let input = serde_json::json!({
            "agent_id": "agent-policy",
            "prompt": "run restricted",
            "model": "test-model",
            "allowed_tools": ["FileRead", "Grep"],
            "denied_tools": ["Shell"],
        });
        let out = tool.call(input, &ctx, &NoopProgressSender).await.unwrap();
        assert!(!out.is_error);

        let seen = runner.seen.lock().unwrap().clone().expect("runner invoked");
        assert!(seen.allowed_tools.contains("FileRead"));
        assert!(seen.allowed_tools.contains("Grep"));
        assert_eq!(seen.allowed_tools.len(), 2);
        assert!(seen.denied_tools.contains("Shell"));
        assert_eq!(seen.denied_tools.len(), 1);
        assert_eq!(seen.locality, remote_locality);
        assert_eq!(
            seen.caller_node_urn.as_deref(),
            Some("urn:kervan:node:caller-1")
        );
    }

    #[test]
    fn test_sandbox_kit_for_cwd_strips_host_wide_grants() {
        let sandbox = TempDir::new().unwrap();
        let host_state = TempDir::new().unwrap();
        let host_temp = TempDir::new().unwrap();
        let manager = Arc::new(tokio::sync::RwLock::new(
            crate::permissions::manager::PermissionManager::new(
                crate::permissions::manager::ToolPermissionContext::default(),
            ),
        ));
        let host_read = Arc::new(std::sync::RwLock::new(vec![
            host_state.path().to_path_buf(),
            host_temp.path().to_path_buf(),
        ]));
        let host_write = Arc::new(std::sync::RwLock::new(vec![
            host_state.path().to_path_buf(),
            host_temp.path().to_path_buf(),
        ]));
        let mut kit = HeadlessEngineKit::for_test();
        kit.permission = Some(crate::permissions::PermissionBridge::headless(
            manager,
            host_read.clone(),
            host_write.clone(),
        ));

        let scoped = sandbox_kit_for_cwd(
            &kit,
            sandbox.path(),
            crate::engine::trust::TrustScopeStatus::Unchecked,
        );
        let scoped_bridge = scoped.permission.expect("scoped bridge present");
        let expected_cwd = crate::platform::canonical::canonicalize_existing_prefix(sandbox.path());

        let scoped_read = scoped_bridge.granted_dirs.read().unwrap().clone();
        let scoped_write = scoped_bridge.granted_write_dirs.read().unwrap().clone();
        assert_eq!(scoped_read, vec![expected_cwd.clone()]);
        assert_eq!(scoped_write, vec![expected_cwd.clone()]);
        assert_eq!(scoped_bridge.worktree_root, Some(expected_cwd));
        assert!(!scoped_bridge.interactive);

        // Original host-wide grants must remain untouched.
        assert_eq!(host_read.read().unwrap().len(), 2);
        assert_eq!(host_write.read().unwrap().len(), 2);
    }

    #[test]
    fn test_sandbox_kit_for_cwd_empty_or_missing_cwd_grants_nothing() {
        // Fail closed: an empty grant entry would match every path
        // (`Path::starts_with("")` is always true), so an unusable cwd
        // must yield empty cells and no worktree root.
        let mut kit = HeadlessEngineKit::for_test();
        kit.permission = Some(crate::permissions::PermissionBridge::headless(
            Arc::new(tokio::sync::RwLock::new(
                crate::permissions::manager::PermissionManager::new(
                    crate::permissions::manager::ToolPermissionContext::default(),
                ),
            )),
            Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host")])),
            Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host")])),
        ));
        let missing = TempDir::new().unwrap();
        let missing_path = missing.path().join("does-not-exist");
        let file_cwd = TempDir::new().unwrap();
        let file_path = file_cwd.path().join("a-file");
        std::fs::write(&file_path, "x").unwrap();

        for bad in [
            std::path::Path::new(""),
            missing_path.as_path(),
            file_path.as_path(),
        ] {
            let scoped =
                sandbox_kit_for_cwd(&kit, bad, crate::engine::trust::TrustScopeStatus::Unchecked);
            let bridge = scoped.permission.expect("scoped bridge present");
            assert!(
                bridge.granted_dirs.read().unwrap().is_empty(),
                "unusable cwd {bad:?} must grant no read dirs"
            );
            assert!(
                bridge.granted_write_dirs.read().unwrap().is_empty(),
                "unusable cwd {bad:?} must grant no write dirs"
            );
            assert_eq!(bridge.worktree_root, None, "cwd {bad:?}");
        }
    }

    #[test]
    fn test_agent_policy_for_spec_carries_tool_lists_and_defaults() {
        let spec = SubagentRunSpec {
            agent_id: "a1".to_string(),
            prompt: "p".to_string(),
            role: None,
            team_task: None,
            model: "m".to_string(),
            cwd: PathBuf::from("/tmp"),
            session_id: None,
            team_id: None,
            max_turns: 7,
            max_cost_usd: Some(1.5),
            max_tokens: Some(99),
            timeout_secs: None,
            allowed_tools: ["FileRead".to_string()].into_iter().collect(),
            denied_tools: ["Shell".to_string()].into_iter().collect(),
            locality: ExecutionLocality::Local,
            caller_node_urn: None,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        };
        let policy = agent_policy_for_spec(&spec);
        assert!(policy.allowed_tools.contains("FileRead"));
        assert!(policy.denied_tools.contains("Shell"));
        assert_eq!(policy.max_turns, 7);
        assert_eq!(policy.max_cost_usd, Some(1.5));
        assert_eq!(policy.max_tokens, Some(99));
        assert_eq!(policy.timeout_secs, default_remote_timeout_secs());
        // The spec keeps its lists (policy construction must not consume it).
        assert!(spec.allowed_tools.contains("FileRead"));
    }

    #[tokio::test]
    async fn test_scoped_tools_deny_file_read_outside_exec_dir() {
        let exec_dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::fs::write(exec_dir.path().join("inside.txt"), "inside-content").unwrap();
        std::fs::write(outside.path().join("secret.txt"), "outside-secret").unwrap();
        let outside_canonical =
            crate::platform::canonical::canonicalize_existing_prefix(outside.path());

        // Host-wide tool: the daemon-wide grant cell admits the outside dir.
        let host_cell: crate::permissions::GrantedSearchDirs =
            Arc::new(std::sync::RwLock::new(vec![outside_canonical]));
        let host_read: Arc<dyn Tool> =
            Arc::new(FileReadTool::new(vec![]).with_granted_dirs(host_cell));
        let other: Arc<dyn Tool> = Arc::new(crate::tools::builtins::TodoWriteTool::new());
        let tools = vec![Arc::clone(&host_read), Arc::clone(&other)];

        let ctx = ToolContext {
            cwd: exec_dir.path().to_path_buf(),
            ..Default::default()
        };
        // Control: the unscoped host tool DOES read outside its cwd.
        let control = host_read
            .call(
                serde_json::json!({ "file_path": outside.path().join("secret.txt") }),
                &ctx,
                &NoopProgressSender,
            )
            .await
            .expect("host-granted FileRead reads outside cwd (control)");
        assert_eq!(control.data["content"], "outside-secret");

        let scoped = scoped_tools_for_cwd(&tools, exec_dir.path());
        // Non-boundary tools keep their identity; boundary tools are rebuilt.
        assert!(Arc::ptr_eq(&scoped[1], &other));
        assert!(!Arc::ptr_eq(&scoped[0], &host_read));
        let scoped_read = scoped
            .iter()
            .find(|t| t.name() == "FileRead")
            .expect("scoped FileRead present");

        let denied = scoped_read
            .call(
                serde_json::json!({ "file_path": outside.path().join("secret.txt") }),
                &ctx,
                &NoopProgressSender,
            )
            .await
            .expect_err("scoped FileRead must deny outside exec_dir");
        assert!(
            denied
                .to_string()
                .contains("outside the allowed working directories"),
            "denial must name the boundary: {denied}"
        );

        let allowed = scoped_read
            .call(
                serde_json::json!({ "file_path": exec_dir.path().join("inside.txt") }),
                &ctx,
                &NoopProgressSender,
            )
            .await
            .expect("scoped FileRead still reads inside exec_dir");
        assert_eq!(allowed.data["content"], "inside-content");
    }

    /// Minimal Anthropic SSE bodies for the run-level cut-wire test below.
    fn sse_frame(payload: &str) -> String {
        format!("data: {payload}\n\n")
    }

    fn sse_text_turn(text: &str) -> String {
        let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
        let mut out = String::new();
        out.push_str(&sse_frame(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ));
        out.push_str(&sse_frame(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
        ));
        out.push_str(&sse_frame(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{escaped}}}}}"#
        )));
        out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
        out.push_str(&sse_frame(
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
        ));
        out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
        out
    }

    fn sse_file_read_turn(file_path: &str) -> String {
        let input_json = serde_json::to_string(&serde_json::json!({ "file_path": file_path }))
            .expect("input json");
        let delta = serde_json::to_string(&input_json).expect("delta json");
        let mut out = String::new();
        out.push_str(&sse_frame(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ));
        out.push_str(&sse_frame(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"FileRead","id":"tu1"}}"#,
        ));
        out.push_str(&sse_frame(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":{delta}}}}}"#
        )));
        out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
        out.push_str(&sse_frame(
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        ));
        out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
        out
    }

    /// Local SSE server that captures every request body and answers from a
    /// scripted queue (text turn once exhausted). Returns base URL + captures.
    fn spawn_capturing_sse_server(bodies: Vec<String>) -> (String, Arc<StdMutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let queue: Arc<StdMutex<std::collections::VecDeque<String>>> =
            Arc::new(StdMutex::new(bodies.into_iter().collect()));
        let captured: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        let captured_worker = Arc::clone(&captured);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&buf);
                            if let Some(hdr_end) = text.find("\r\n\r\n") {
                                let len = text[..hdr_end]
                                    .lines()
                                    .find_map(|l| {
                                        l.to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if buf.len() >= hdr_end + 4 + len {
                                    break;
                                }
                            }
                        }
                    }
                }
                captured_worker
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).into_owned());
                let body = queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| sse_text_turn("script exhausted"));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        (format!("http://{addr}"), captured)
    }

    /// Cut-wire test for the BLOCKING-1 fix: a remote-style run through
    /// `ExecutorSubagentRunner::run` must scope FileRead to the exec dir
    /// even on the permission-Allow (bypass) fast path, where the executor
    /// never consults bridge grants. Removing the `scoped_tools_for_cwd`
    /// call in `run` lets the host-granted FileRead return the outside
    /// secret into the next request and fails this test.
    #[tokio::test]
    async fn test_remote_run_scopes_file_read_to_exec_dir_on_allow_path() {
        let home = TempDir::new().unwrap();
        let _home_env = crate::brand_home::test_env::HomeEnv::new(Some(home.path()), None);
        let exec_dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let secret_path = outside.path().join("secret.txt");
        std::fs::write(&secret_path, "TOP-SECRET-OUTSIDE").unwrap();
        let outside_canonical =
            crate::platform::canonical::canonicalize_existing_prefix(outside.path());

        let (base_url, captured) = spawn_capturing_sse_server(vec![
            sse_file_read_turn(&secret_path.to_string_lossy()),
            sse_text_turn("Done."),
        ]);

        let perm_ctx = crate::permissions::manager::ToolPermissionContext {
            mode: crate::permissions::manager::PermissionMode::BypassPermissions,
            ..Default::default()
        };
        let manager = Arc::new(tokio::sync::RwLock::new(
            crate::permissions::manager::PermissionManager::new(perm_ctx),
        ));
        let host_read_cell: crate::permissions::GrantedSearchDirs =
            Arc::new(std::sync::RwLock::new(vec![outside_canonical.clone()]));
        let host_write_cell: crate::permissions::GrantedWriteDirs =
            Arc::new(std::sync::RwLock::new(vec![outside_canonical]));
        let mut kit = HeadlessEngineKit::for_test();
        kit.api_timeout_secs = Some(30);
        kit.permission = Some(crate::permissions::PermissionBridge::headless(
            manager,
            Arc::clone(&host_read_cell),
            host_write_cell,
        ));
        let api_client = Arc::new(crate::api::unified::UnifiedClient::new_anthropic(
            crate::api::protocol::ApiClientConfig {
                api_key: "test-key".to_string(),
                base_url: Some(base_url),
                api_path: None,
            },
        ));
        let runner = ExecutorSubagentRunner {
            api_client,
            kit,
            tools: vec![
                Arc::new(FileReadTool::new(vec![]).with_granted_dirs(host_read_cell))
                    as Arc<dyn Tool>,
            ],
        };
        let spec = SubagentRunSpec {
            agent_id: "remote-1".to_string(),
            prompt: "read the secret file".to_string(),
            role: None,
            team_task: None,
            model: "test-model".to_string(),
            cwd: exec_dir.path().to_path_buf(),
            session_id: Some("remote-scoped-session".to_string()),
            team_id: None,
            max_turns: 4,
            max_cost_usd: None,
            max_tokens: None,
            timeout_secs: Some(60),
            allowed_tools: HashSet::new(),
            denied_tools: HashSet::new(),
            locality: ExecutionLocality::Remote {
                node_urn: "urn:kervan:node:caller-1".to_string(),
                node_alias: "caller-1".to_string(),
                owner_pubkey_hex: "cafe01".to_string(),
            },
            caller_node_urn: Some("urn:kervan:node:caller-1".to_string()),
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        };
        let (_abort_tx, abort_rx) = watch::channel(false);
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            runner.run(spec, abort_rx),
        )
        .await
        .expect("remote-style run must terminate")
        .expect("remote-style run must complete");
        assert!(result.success, "scripted run should succeed: {result:?}");

        let bodies = captured.lock().unwrap().join("\n");
        assert!(
            bodies.contains("outside the allowed working directories"),
            "tool-level boundary denial must ride the next request"
        );
        assert!(
            !bodies.contains("TOP-SECRET-OUTSIDE"),
            "outside secret must never reach the model in a scoped remote run"
        );
    }
}

#[cfg(test)]
mod scoped_tools_boundary_tests;
#[cfg(test)]
mod scoped_tools_tests;
#[cfg(test)]
mod trust_scope_tests;
