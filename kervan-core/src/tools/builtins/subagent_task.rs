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
use crate::engine::team::remote_dispatch::MAX_WORKTREE_PATCH_BYTES;
use crate::engine::team::worktree::WorktreeManager;
use crate::tools::trait_def::{
    ExecutionLocality, JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use crate::utils::command::run_command_async;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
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

/// Reads the isolated worktree's start commit, cleaning up the fresh worktree
/// on failure so a `rev-parse` error never leaks a branch or directory (#1442
/// review M2). If cleanup cannot remove the directory, its path and branch are
/// named in the error for inspection.
async fn read_isolated_worktree_base_sha(
    repo_root: &std::path::Path,
    exec_dir: &std::path::Path,
    branch: &str,
) -> Result<String, ToolError> {
    let fail = |detail: String| async move {
        let _ = WorktreeManager::cleanup_worktree_force(repo_root, exec_dir, branch).await;
        let retained = exec_dir.exists().then(|| {
            format!(
                "; worktree retained at '{}' (branch '{branch}')",
                exec_dir.display()
            )
        });
        ToolError::ExecutionFailed(format!(
            "Failed to read isolated worktree HEAD: {detail}{}",
            retained.unwrap_or_default()
        ))
    };
    let outcome = run_command_async("git", &["rev-parse", "HEAD"], Some(exec_dir)).await;
    match outcome {
        Ok(out) if out.success() && !out.stdout.trim().is_empty() => {
            Ok(out.stdout.trim().to_string())
        }
        Ok(out) => Err(fail(out.stderr.trim().to_string()).await),
        Err(e) => Err(fail(e.to_string()).await),
    }
}

/// Validates a caller-supplied git ref before passing it to `git`. Rejects
/// option-like strings, whitespace/control bytes, `..` traversal and `@{...}`
/// expressions so a remote peer cannot turn a ref into a git flag or rev query.
fn valid_git_ref(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with('-')
        && !raw.contains("..")
        && !raw.contains('@')
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
}

/// Commits any uncommitted changes in the peer's isolated worktree, emits a
/// bounded binary patch against its start commit, and cleans up the peer
/// worktree after the patch is safely captured.
///
/// Any failure that could strand work returns an error naming the preserved
/// worktree path and branch. A cleanup failure after patch capture is returned
/// as an explicit retain reason (the work itself is still returned).
async fn finalize_isolated_worktree(
    repo_root: &std::path::Path,
    exec_dir: &std::path::Path,
    branch: &str,
    base_sha: &str,
    agent_id: &str,
) -> Result<(String, Option<String>), ToolError> {
    let preserve = |reason: &str| {
        ToolError::ExecutionFailed(format!(
            "{reason} Peer worktree preserved at '{}' (branch '{branch}'); no patch returned.",
            exec_dir.display()
        ))
    };
    let msg = format!("feat(team): remote agent {agent_id} completed");
    if let Err(e) = WorktreeManager::commit_task(exec_dir, &msg, None).await {
        return Err(preserve(&format!(
            "Failed to commit remote worktree changes: {}",
            e.message
        )));
    }
    let diff = run_command_async(
        "git",
        &["diff", "--binary", base_sha, "HEAD"],
        Some(exec_dir),
    )
    .await
    .map_err(|e| preserve(&format!("Failed to run git diff for remote worktree: {e}")))?;
    if !diff.success() {
        return Err(preserve(&format!(
            "Failed to diff remote worktree against '{base_sha}': {}",
            diff.stderr.trim()
        )));
    }
    if diff.stdout.len() > MAX_WORKTREE_PATCH_BYTES {
        return Err(preserve(&format!(
            "Remote worktree patch is {} bytes (cap {MAX_WORKTREE_PATCH_BYTES})",
            diff.stdout.len()
        )));
    }
    // Patch is captured; safe to remove the peer worktree and branch.
    let _ = WorktreeManager::cleanup_worktree_force(repo_root, exec_dir, branch).await;
    let retain_reason = exec_dir.exists().then(|| {
        format!(
            "Peer worktree cleanup did not remove '{}' (branch '{branch}'); retained for inspection.",
            exec_dir.display()
        )
    });
    Ok((diff.stdout, retain_reason))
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
                "base_ref": {
                    "type": "string",
                    "description": "Optional git ref to branch the isolated worktree from (defaults to this node's clone HEAD); returned work is diffed against that start commit."
                },
                "target_branch": {
                    "type": "string",
                    "description": "Caller's target branch for the harvest merge (informational on the executing node)."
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
        let base_ref = input
            .get("base_ref")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        if let Some(ref r) = base_ref {
            if !valid_git_ref(r) {
                return Err(ToolError::Refused(format!(
                    "invalid 'base_ref' git ref '{r}'"
                )));
            }
        }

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
        let mut isolated_repo_root: Option<PathBuf> = None;
        let mut worktree_base_sha: Option<String> = None;
        let exec_dir = if isolate {
            if project_slug.is_empty() {
                return Err(ToolError::ExecutionFailed(
                    "worktree-isolated remote execution requires 'project_slug'".to_string(),
                ));
            }
            let repo_root = self.resolve_local_repo_root(&project_slug).await?;
            let wt = WorktreeManager::create_worktree(&repo_root, &unique, "remote", base_ref)
                .await
                .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
            let sha =
                read_isolated_worktree_base_sha(&repo_root, &wt.path, &wt.branch_name).await?;
            worktree_branch = Some(wt.branch_name);
            isolated_repo_root = Some(repo_root);
            worktree_base_sha = Some(sha);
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
        let mut run = self.runner.run(spec, abort_rx).await;

        // 4b. #1442: capture uncommitted work deterministically, return a
        // caller-mergeable patch, and clean up the peer worktree. On any
        // failure the peer worktree is preserved with an explicit reason.
        let mut worktree_patch: Option<String> = None;
        let mut retained_reason: Option<String> = None;
        if isolate {
            let branch = worktree_branch.as_deref().unwrap_or("unknown");
            if matches!(&run, Ok(result) if result.success) {
                let repo_root = isolated_repo_root.as_deref().unwrap_or(&exec_dir);
                let base_sha = worktree_base_sha.as_deref().unwrap_or("HEAD");
                match finalize_isolated_worktree(repo_root, &exec_dir, branch, base_sha, &agent_id)
                    .await
                {
                    Ok((patch, reason)) => {
                        worktree_patch = Some(patch);
                        retained_reason = reason;
                    }
                    Err(e) => {
                        retained_reason = Some(e.to_string());
                        run = Ok(AgentResult::failure(&agent_id, e.to_string()));
                    }
                }
            } else {
                retained_reason = Some(format!(
                    "Remote sub-agent run did not succeed; peer worktree preserved at '{}' (branch '{branch}') for inspection.",
                    exec_dir.display()
                ));
            }
        }

        // 5. Report honestly: real spend, real execution dir, real outcome.
        let mut data = serde_json::json!({
            "agent_id": agent_id,
            "execution_dir": exec_dir.to_string_lossy(),
        });
        if let Some(ref branch) = worktree_branch {
            data["worktree_branch"] = serde_json::json!(branch);
        }
        if isolate {
            // Empty string = clean worktree with no code changes. Its presence
            // is part of the wire contract so the caller fails loudly on a
            // legacy peer that omits it instead of reporting silent success.
            // Base64 framing keeps the binary diff byte-exact through the
            // ExtractionGuard / WireScrubber passes (credential-shaped lines in
            // ordinary code or fixtures would otherwise be redacted into
            // `[REDACTED_SECRET]`, silently corrupting the applied work).
            data["worktree_patch"] =
                serde_json::json!(BASE64.encode(worktree_patch.unwrap_or_default()));
        }
        if let Some(reason) = retained_reason {
            data["worktree_retained_reason"] = serde_json::json!(reason);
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
#[path = "subagent_task_tests.rs"]
mod tests;

#[cfg(test)]
mod scoped_tools_boundary_tests;
#[cfg(test)]
mod scoped_tools_tests;
#[cfg(test)]
mod trust_scope_tests;
