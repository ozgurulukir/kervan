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

/// Derive a sandbox-scoped `HeadlessEngineKit` whose `PermissionBridge`
/// grants read/write access ONLY to `cwd` (canonicalized if possible, fallback
/// to `cwd`), stripping any host-wide `granted_dirs` and `granted_write_dirs`
/// (such as `~/.kervan`, OS temp, or `additional_write_dirs`).
fn sandbox_kit_for_cwd(kit: &HeadlessEngineKit, cwd: &std::path::Path) -> HeadlessEngineKit {
    let mut scoped_kit = kit.clone();
    if let Some(ref bridge) = kit.permission {
        let scoped_cwd = crate::platform::canonical::canonicalize_existing_prefix(cwd);
        let mut scoped_bridge = bridge.clone();
        scoped_bridge.granted_dirs = Arc::new(std::sync::RwLock::new(vec![scoped_cwd.clone()]));
        scoped_bridge.granted_write_dirs = Arc::new(std::sync::RwLock::new(vec![scoped_cwd]));
        scoped_bridge.interactive = false;
        scoped_kit.permission = Some(scoped_bridge);
    }
    scoped_kit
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
        let policy = AgentPolicy {
            allowed_tools: spec.allowed_tools,
            denied_tools: spec.denied_tools,
            max_turns: spec.max_turns,
            max_cost_usd: spec.max_cost_usd,
            max_tokens: spec.max_tokens,
            timeout_secs: spec
                .timeout_secs
                .unwrap_or_else(default_remote_timeout_secs),
        };
        let scoped_kit = sandbox_kit_for_cwd(&self.kit, &spec.cwd);
        TeamExecutor::execute_single_agent(
            self.api_client.clone(),
            self.tools.clone(),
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

        let scoped = sandbox_kit_for_cwd(&kit, sandbox.path());
        let scoped_bridge = scoped.permission.expect("scoped bridge present");
        let expected_cwd = crate::platform::canonical::canonicalize_existing_prefix(sandbox.path());

        let scoped_read = scoped_bridge.granted_dirs.read().unwrap().clone();
        let scoped_write = scoped_bridge.granted_write_dirs.read().unwrap().clone();
        assert_eq!(scoped_read, vec![expected_cwd.clone()]);
        assert_eq!(scoped_write, vec![expected_cwd]);
        assert!(!scoped_bridge.interactive);

        // Original host-wide grants must remain untouched.
        assert_eq!(host_read.read().unwrap().len(), 2);
        assert_eq!(host_write.read().unwrap().len(), 2);
    }
}
