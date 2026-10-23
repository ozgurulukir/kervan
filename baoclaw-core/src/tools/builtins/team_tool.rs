use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::api::unified::UnifiedClient;
use crate::engine::team::events::TeamEvent;
use crate::engine::team::types::{AgentTeam, SubAgent, SubAgentStatus, TeamBudget, TeamMode};
use crate::engine::team::TeamExecutor;
use crate::tools::registry::{ToolRegistryHandle, ToolSource};
use crate::tools::trait_def::*;

use crate::config::TeamsConfig;

/// TeamTool — orchestrates a team of specialized sub-agents in parallel,
/// sequence, or DAG dependency mode.
///
/// Features:
/// - Supports custom multi-agent DAGs with explicit dependency ordering.
/// - Supports pre-defined workflow templates (e.g., `software_audit`).
/// - Backward-compatible with legacy single-agent calls (`AgentTool {"prompt": ...}`).
/// - Enforces anti-forkbomb isolation: sub-agents cannot recursively spawn teams.
/// - Aggregates shared blackboard state, token metrics, and execution costs.
pub struct TeamTool {
    api_client: Arc<UnifiedClient>,
    tools: ToolSource,
    kit: crate::engine::kit::HeadlessEngineKit,
    config: TeamsConfig,
    project_registry: Option<Arc<crate::engine::projects::ProjectRegistry>>,
}

impl TeamTool {
    /// Create a TeamTool with static tools.
    pub fn new_with_full_tools(
        api_client: Arc<UnifiedClient>,
        available_tools: Vec<Arc<dyn Tool>>,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            api_client,
            tools: ToolSource::Static(available_tools),
            kit,
            config: TeamsConfig::default(),
            project_registry: None,
        }
    }

    /// Live-catalog variant: snapshots the registry for sub-agent spawning.
    pub fn new_with_registry(
        api_client: Arc<UnifiedClient>,
        registry: ToolRegistryHandle,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            api_client,
            tools: ToolSource::Registry(registry),
            kit,
            config: TeamsConfig::default(),
            project_registry: None,
        }
    }

    /// Set a custom teams configuration.
    pub fn with_teams_config(mut self, config: TeamsConfig) -> Self {
        self.config = config;
        self
    }

    /// Set a custom default max turns per sub-agent.
    pub fn with_default_max_turns(mut self, turns: u32) -> Self {
        self.config.default_turn_limit = turns;
        self
    }

    /// Attach a workspace project registry for cross-project team dispatch.
    pub fn with_project_registry(
        mut self,
        registry: Arc<crate::engine::projects::ProjectRegistry>,
    ) -> Self {
        self.project_registry = Some(registry);
        self
    }

    /// Resolve the catalog store a dispatch should use: the kit's store when
    /// the team stays in the store's own workspace, otherwise a store rooted
    /// at `<target>/.baoclaw/` so deliverables land in the project they
    /// belong to instead of the dispatching workspace's store. The target
    /// store is stamped with the registry-derived project slug so deliverable
    /// URNs and fleet events carry the identity cross-project lookups resolve
    /// against.
    async fn catalog_store_for_target(
        &self,
        target_cwd: &std::path::Path,
    ) -> Option<Arc<crate::engine::catalog::CatalogStore>> {
        let dispatch_catalog = self.kit.catalog.as_ref()?;
        let target_db = target_cwd.join(".baoclaw").join("catalog-events.db");
        if let crate::engine::catalog::store::StoreBackend::File {
            ref events_db_path, ..
        } = dispatch_catalog.backend()
        {
            if same_file_path(events_db_path, &target_db).await {
                return None;
            }
        }

        let store = match crate::engine::catalog::CatalogStore::open(&target_db).await {
            Ok(s) => Arc::new(s),
            Err(e) => {
                eprintln!(
                    "[team] Cannot open catalog store for target workspace '{}': {} — deliverables will be cataloged in the dispatching workspace's store",
                    target_cwd.display(),
                    e
                );
                return None;
            }
        };

        // Join the fleet: federation resolves cross-project URN lookups
        // inside the dispatch, and the shared bus relays deliverable events
        // to the daemon's federation listener.
        let registry = self
            .project_registry
            .clone()
            .or_else(|| self.kit.project_registry.clone());

        // Slug identity rule: a registered target takes its registry slug
        // (what find_project_by_slug matches), so URNs minted during the run
        // resolve back to this store from any workspace. Unregistered targets
        // fall back to cwd-based detection.
        let slug = match registry.as_ref() {
            Some(reg) => {
                let projects = reg.list().await;
                let mut registered_slug = None;
                for p in &projects {
                    if same_file_path(std::path::Path::new(&p.cwd), target_cwd).await {
                        registered_slug = Some(crate::engine::catalog::federation::slug_for_cwd(
                            &p.cwd, &p.id,
                        ));
                        break;
                    }
                }
                match registered_slug {
                    Some(slug) => slug,
                    None => {
                        crate::engine::catalog::NamingTemplateEngine::detect_project_slug(
                            target_cwd,
                        )
                        .await
                    }
                }
            }
            None => {
                crate::engine::catalog::NamingTemplateEngine::detect_project_slug(target_cwd).await
            }
        };
        store.set_project_slug(&slug).await;

        if let Some(reg) = registry {
            let mut fed = crate::engine::catalog::FederatedCatalog::new(reg)
                .with_local_store(slug.clone(), (*store).clone());
            if let Some(bus) = self.kit.fleet_bus.clone() {
                fed = fed.with_fleet_bus(Arc::clone(&bus));
                store.set_fleet_bus(&slug, bus).await;
            }
            store.set_federation(Arc::new(fed)).await;
        }

        Some(store)
    }

    /// Helper to resolve target project cwd and memory store for execution or testing.
    pub async fn resolve_target_project(
        &self,
        target_project_name: Option<&str>,
        caller_cwd: &std::path::Path,
    ) -> Result<
        (
            PathBuf,
            Option<String>,
            Option<Arc<crate::engine::memory::MemoryStore>>,
        ),
        ToolError,
    > {
        if let Some(proj_query) = target_project_name {
            if proj_query.trim().eq_ignore_ascii_case("home") {
                let home_workspace =
                    crate::engine::session_persistence::default_home_workspace_dir();
                let store = Arc::new(crate::engine::memory::MemoryStore::load());
                return Ok((home_workspace, Some("Home HQ".to_string()), Some(store)));
            }

            let registry_opt = self
                .project_registry
                .as_ref()
                .or(self.kit.project_registry.as_ref());
            let resolved = if let Some(reg) = registry_opt {
                match reg.find_project(proj_query).await {
                    Ok(entry) => Ok((PathBuf::from(&entry.cwd), Some(entry.description.clone()))),
                    Err(e) => {
                        let p = PathBuf::from(proj_query);
                        if p.is_dir() {
                            let label = p.file_name().map(|n| n.to_string_lossy().to_string());
                            Ok((p, label))
                        } else {
                            Err(e)
                        }
                    }
                }
            } else {
                let p = PathBuf::from(proj_query);
                if p.is_dir() {
                    let label = p.file_name().map(|n| n.to_string_lossy().to_string());
                    Ok((p, label))
                } else {
                    Err(format!(
                        "Project registry unavailable and path '{}' does not exist",
                        proj_query
                    ))
                }
            };

            match resolved {
                Ok((cwd, label)) => {
                    let mem_path = if cwd.join(".baoclaw").exists() {
                        cwd.join(".baoclaw").join("memory.jsonl")
                    } else {
                        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
                        PathBuf::from(&home).join(".baoclaw").join("memory.jsonl")
                    };
                    let store =
                        Arc::new(crate::engine::memory::MemoryStore::load_with_path(mem_path));
                    Ok((cwd, label, Some(store)))
                }
                Err(err_msg) => Err(ToolError::ExecutionFailed(format!(
                    "Cannot resolve target project '{}': {}. Use ProjectTool(operation: \"list\") to view registered workspaces.",
                    proj_query, err_msg
                ))),
            }
        } else {
            // Check if caller is in Home Base context (scratchpad workspace or home directory)
            let is_home_context = {
                let default_workspace =
                    crate::engine::session_persistence::default_home_workspace_dir();
                let home_env = std::env::var("HOME").ok().map(PathBuf::from);
                caller_cwd == default_workspace
                    || home_env.as_ref().is_some_and(|h| caller_cwd == h)
                    || caller_cwd.ends_with(".baoclaw/workspace")
                    || caller_cwd.ends_with(".baoclaw/scratch")
                    || (caller_cwd.file_name().is_some_and(|n| n == "workspace")
                        && caller_cwd
                            .parent()
                            .and_then(|p| p.file_name())
                            .is_some_and(|n| n == ".baoclaw"))
            };

            if is_home_context {
                let registry_opt = self
                    .project_registry
                    .as_ref()
                    .or(self.kit.project_registry.as_ref());
                if let Some(reg) = registry_opt {
                    let projects = reg.list().await;
                    match projects.len() {
                        0 => {
                            return Err(ToolError::ExecutionFailed(
                                "No projects are registered in BaoClaw. Register a project workspace first using ProjectTool(operation: 'register', cwd: '/path/to/project').".to_string(),
                            ));
                        }
                        1 => {
                            let single = &projects[0];
                            eprintln!(
                                "[team-orchestration] Auto-targeted single registered project: {} ({})",
                                single.description, single.cwd
                            );
                            let cwd = PathBuf::from(&single.cwd);
                            let mem_path = if cwd.join(".baoclaw").exists() {
                                cwd.join(".baoclaw").join("memory.jsonl")
                            } else {
                                let home =
                                    std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
                                PathBuf::from(&home).join(".baoclaw").join("memory.jsonl")
                            };
                            let store = Arc::new(
                                crate::engine::memory::MemoryStore::load_with_path(mem_path),
                            );
                            return Ok((cwd, Some(single.description.clone()), Some(store)));
                        }
                        _ => {
                            let names: Vec<String> = projects
                                .iter()
                                .map(|p| format!("'{}' ({})", p.description, p.cwd))
                                .collect();
                            return Err(ToolError::ExecutionFailed(format!(
                                "Cannot dispatch team from Home Base without a target project. Multiple projects are registered ({}). Use ProjectTool(operation: 'list') to view workspaces and specify 'project': '<name>' in TeamTool.",
                                names.join(", ")
                            )));
                        }
                    }
                } else {
                    return Err(ToolError::ExecutionFailed(
                        "Cannot dispatch team from Home Base without a target project: Project registry is unavailable.".to_string(),
                    ));
                }
            }

            Ok((caller_cwd.to_path_buf(), None, None))
        }
    }
}

/// Compare two file paths for identity, canonicalizing so symlinked or
/// differently spelled workspaces still match. Falls back to comparing
/// through canonicalized parents when either path does not exist yet (e.g.
/// the target workspace has no `.baoclaw/` dir on first dispatch).
async fn same_file_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(a_canon), Ok(b_canon)) = (
        tokio::fs::canonicalize(a).await,
        tokio::fs::canonicalize(b).await,
    ) {
        return a_canon == b_canon;
    }
    let (Some(a_parent), Some(b_parent)) = (a.parent(), b.parent()) else {
        return false;
    };
    let (Some(a_name), Some(b_name)) = (a.file_name(), b.file_name()) else {
        return false;
    };
    match (
        tokio::fs::canonicalize(a_parent).await,
        tokio::fs::canonicalize(b_parent).await,
    ) {
        (Ok(a_canon), Ok(b_canon)) => a_canon.join(a_name) == b_canon.join(b_name),
        _ => false,
    }
}

#[async_trait]
impl Tool for TeamTool {
    fn name(&self) -> &str {
        "TeamTool"
    }

    fn aliases(&self) -> Vec<&str> {
        // Alias "Team", "AgentTool", and "Agent" so legacy single-agent delegations
        // transparently route to TeamTool without breaking existing prompts.
        vec!["Team", "AgentTool", "Agent"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "task": {
                    "type": "string",
                    "description": "The overall mission or objective for the sub-agent team to accomplish."
                },
                "prompt": {
                    "type": "string",
                    "description": "Legacy alias for 'task'. Used when delegating a single task to a sub-agent."
                },
                "mode": {
                    "type": "string",
                    "enum": ["parallel", "sequence", "dag"],
                    "description": "Execution mode: 'parallel' runs independent agents concurrently; 'sequence' chains agents step-by-step passing intermediate state; 'dag' runs in topological dependency waves. Default is 'parallel'."
                },
                "template": {
                    "type": "string",
                    "enum": ["software_audit", "refactor_analysis", "test_coverage"],
                    "description": "Optional pre-configured team workflow template."
                },
                "agents": {
                    "type": "array",
                    "description": "List of specialized sub-agent definitions to compose the team. Required for custom DAGs.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {
                                "type": "string",
                                "description": "Unique agent identifier (e.g. 'sec_auditor', 'test_runner')."
                            },
                            "role": {
                                "type": "string",
                                "description": "Human-readable role or title (e.g. 'Security Auditor')."
                            },
                            "prompt": {
                                "type": "string",
                                "description": "Task instructions for this specific sub-agent."
                            },
                            "dependencies": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Agent IDs that must complete before this agent runs (for DAG mode)."
                            },
                            "allowed_tools": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional tool whitelist for least-privilege access (e.g. ['FileReadTool', 'GrepTool'])."
                            },
                            "max_turns": {
                                "type": "integer",
                                "description": "Maximum tool turns for this sub-agent."
                            },
                            "max_tokens": {
                                "type": "integer",
                                "description": "Optional token cap for this sub-agent, overriding the team-level limit (use for cheap recon agents; leave unset for tool-heavy work)."
                            },
                            "timeout_secs": {
                                "type": "integer",
                                "description": "Optional wall-clock timeout in seconds for this sub-agent, overriding the team-level timeout."
                            },
                            "output_file": {
                                "type": "string",
                                "description": "Optional relative destination path (e.g. 'docs/history/audit.md') where this sub-agent's deliverable will be saved, versioned, and cataloged. If the agent writes this path itself, the final-message harvest is skipped so agent-authored content is never overwritten (an ArtifactConflict warning is emitted)."
                            },
                            "deliverables": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional RELATIVE paths (e.g. ['out/report.md']) this sub-agent declares it will produce. On fleet-mesh remote dispatch they are published into the executing node's CAS store, sha-verified, and returned as a {path, urn, sha256} manifest that the caller materializes and registers sha-anchored in its catalog. An absent or empty list means no publication. Local runs ignore the list."
                            },
                            "node_affinity": {
                                "type": "string",
                                "description": "Optional target node affinity for fleet execution (node alias or URN). If the node is unavailable, execution fails loudly unless fallback_local: true."
                            },
                            "required_capabilities": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional hardware/toolchain capability tags required on the executing host (e.g. ['cuda', 'cargo'])."
                            },
                            "fallback_local": {
                                "type": "boolean",
                                "description": "Optional: When true, allows falling back to local execution if node affinity or capabilities cannot be matched. Default is false (fail loudly)."
                            }
                        },
                        "required": ["id", "prompt"]
                    }
                },
                "node_affinity": {
                    "type": "string",
                    "description": "Optional default node affinity for all sub-agents in the team."
                },
                "required_capabilities": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional default required capabilities for all sub-agents in the team."
                },
                "fallback_local": {
                    "type": "boolean",
                    "description": "Optional default fallback_local flag for all sub-agents. When false (default), unmatched affinity fails loudly."
                },
                "count": {
                    "type": "integer",
                    "description": "For parallel mode without explicit agent definitions, number of parallel workers to spawn (default 1)."
                },
                "project": {
                    "type": "string",
                    "description": "Optional: target project name, ID prefix, or directory path to execute the sub-agent team in. When provided, the team runs isolated in the target project workspace. Tip: Use ProjectTool(operation: 'list') to discover available workspaces."
                },
                "max_turns": {
                    "type": "integer",
                    "description": "Default maximum turns per sub-agent (default 10)."
                },
                "policy": {
                    "type": "object",
                    "properties": {
                        "max_tokens_per_agent": {
                            "type": "integer",
                            "description": "Token cap per sub-agent. Omit to inherit teams.max_tokens_per_agent (default: no token cap)."
                        },
                        "max_cost_per_agent": {
                            "type": "number",
                            "description": "Cost cap in USD per sub-agent. Omit to inherit teams.max_cost_per_agent (default $1.00)."
                        },
                        "agent_timeout_secs": {
                            "type": "integer",
                            "description": "Wall-clock timeout in seconds per sub-agent. Omit to inherit teams.agent_timeout_secs (default 900s)."
                        }
                    },
                    "description": "Optional per-call execution limits for sub-agents, overriding the teams config. Raise budgets for tool-heavy work (edit files, run tests) that dies at tight caps."
                },
                "if_stale": {
                    "type": "boolean",
                    "description": "Optional: If true, checks if all declared agent output_file or deliverables artifacts are already fresh on disk. If all are fresh, skips execution immediately to save tokens."
                },
                "on_completion": {
                    "type": "string",
                    "description": "Optional completion hook: the name of an existing wake subscription to trigger when the team reaches terminal status, OR any other text, which runs as a follow-up prompt in a fresh session seeded with the team outcome."
                },
                "deliverables": {
                    "type": "array",
                    "items": {
                        "type": "string"
                    },
                    "description": "Optional target deliverable file paths to verify for freshness when if_stale is true."
                },
                "required_deliverables": {
                    "type": "array",
                    "items": {
                        "type": "string"
                    },
                    "description": "Optional list of required deliverable URNs (e.g. cross-project dependencies). Execution pauses or fails with an actionable error if any deliverable is missing or stale."
                },
                "isolate_worktrees": {
                    "type": "boolean",
                    "description": "Optional: When true, parallel tasks in DAG or parallel waves execute inside isolated ephemeral git worktrees, preventing working tree collisions and automatically merging non-conflicting changes on completion."
                },
                "git_merge_strategy": {
                    "type": "string",
                    "enum": ["commit", "squash"],
                    "description": "Optional: Strategy when merging worktree branches back into the working branch. 'commit' (default) creates a merge/fast-forward commit. 'squash' stages changes in the working tree without committing, giving the user full staging and commit ownership."
                },
                "git_author": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "email": { "type": "string" }
                    },
                    "description": "Optional: Custom git author for task commits. If omitted, inherits user identity from `git config user.name` and `git config user.email`."
                }
            })),
            required: None,
            description: Some(
                "Orchestrate a team of specialized sub-agents in parallel, sequence, or DAG dependency mode. \
                 Use for broad multi-file audits, complex refactoring across packages, concurrent test sweeps, \
                 or single isolated investigations.".to_string(),
            ),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Orchestrate an independent team of specialized sub-agents to solve complex tasks. \
         Supports parallel execution (broad scans), sequential execution (chained stages), \
         and DAG dependency graphs (analysis waves followed by synthesis). \
         Specify 'project' to dispatch the team directly into another registered project repository. \
         Pass 'isolate_worktrees: true' to allocate dedicated git worktree sandboxes per agent with automatic conflict checking. \
         In multi-host fleet meshes, sub-agents can declare 'node_affinity' or 'required_capabilities' for remote node routing. \
         If an affinity target cannot be resolved or is unreachable, execution halts with a loud error unless 'fallback_local: true' is explicitly provided. \
         Remote dispatch also requires a configured fleet-mesh dispatcher on this node (without one, remote-pinned agents fail with 'remote_dispatcher_missing'), and it is incompatible with worktree isolation. \
         Sub-agents share a blackboard state (SharedState) for passing structured findings and \
         can declare 'output_file' for deliverable persistence. Pass 'if_stale: true' to skip execution \
         if target deliverables are already fresh. Supports 'required_deliverables: [\"urn:baoclaw:artifact:...\"]' \
         to require upstream deliverables before execution. For simple single-agent tasks, supply 'prompt'."
            .to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        if !self.config.enabled {
            return ValidationResult::Invalid {
                message: "Team orchestration is disabled in baoclaw configuration.".to_string(),
                code: Some("teams_disabled".to_string()),
            };
        }

        let has_task = input
            .get("task")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_prompt = input
            .get("prompt")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);

        if !has_task && !has_prompt {
            return ValidationResult::Invalid {
                message: "Missing 'task' or 'prompt' field. Provide a description of the team goal or sub-agent task.".to_string(),
                code: None,
            };
        }

        if let Some(mode) = input.get("mode").and_then(|v| v.as_str()) {
            if !["parallel", "sequence", "dag"].contains(&mode) {
                return ValidationResult::Invalid {
                    message: format!(
                        "Invalid mode '{}'. Must be one of: parallel, sequence, dag.",
                        mode
                    ),
                    code: None,
                };
            }
        }

        if let Some(count) = input.get("count").and_then(|v| v.as_u64()) {
            if count as usize > self.config.max_subagents_per_team {
                return ValidationResult::Invalid {
                    message: format!(
                        "Sub-agent count ({}) exceeds maximum allowed per team ({}).",
                        count, self.config.max_subagents_per_team
                    ),
                    code: Some("exceeds_max_subagents".to_string()),
                };
            }
        }

        if let Some(agents) = input.get("agents").and_then(|v| v.as_array()) {
            if agents.len() > self.config.max_subagents_per_team {
                return ValidationResult::Invalid {
                    message: format!(
                        "Defined sub-agents ({}) exceed maximum allowed per team ({}).",
                        agents.len(),
                        self.config.max_subagents_per_team
                    ),
                    code: Some("exceeds_max_subagents".to_string()),
                };
            }

            // A zero budget override would kill the agent at its first
            // budget check; reject it up front like the policy object does.
            for (idx, agent_val) in agents.iter().enumerate() {
                if agent_val.get("max_tokens").and_then(|v| v.as_u64()) == Some(0) {
                    return ValidationResult::Invalid {
                        message: format!("agents[{}].max_tokens must be at least 1 token.", idx),
                        code: Some("invalid_policy".to_string()),
                    };
                }
                if agent_val.get("timeout_secs").and_then(|v| v.as_u64()) == Some(0) {
                    return ValidationResult::Invalid {
                        message: format!("agents[{}].timeout_secs must be at least 1 second.", idx),
                        code: Some("invalid_policy".to_string()),
                    };
                }
            }
        }

        if let Some(policy_val) = input.get("policy") {
            if !policy_val.is_object() {
                return ValidationResult::Invalid {
                    message: "'policy' must be an object with optional keys max_tokens_per_agent, max_cost_per_agent, agent_timeout_secs.".to_string(),
                    code: Some("invalid_policy".to_string()),
                };
            }
            match serde_json::from_value::<TeamPolicyOverride>(policy_val.clone()) {
                Ok(ov) => {
                    if ov.max_tokens_per_agent == Some(0) {
                        return ValidationResult::Invalid {
                            message: "'policy.max_tokens_per_agent' must be at least 1 token."
                                .to_string(),
                            code: Some("invalid_policy".to_string()),
                        };
                    }
                    if ov
                        .max_cost_per_agent
                        .map(|cost| !cost.is_finite() || cost < 0.0)
                        .unwrap_or(false)
                    {
                        return ValidationResult::Invalid {
                            message:
                                "'policy.max_cost_per_agent' must be a non-negative finite number."
                                    .to_string(),
                            code: Some("invalid_policy".to_string()),
                        };
                    }
                    if ov.agent_timeout_secs.is_some_and(|secs| secs == 0) {
                        return ValidationResult::Invalid {
                            message: "'policy.agent_timeout_secs' must be at least 1 second."
                                .to_string(),
                            code: Some("invalid_policy".to_string()),
                        };
                    }
                }
                Err(e) => {
                    return ValidationResult::Invalid {
                        message: format!("Invalid 'policy' object: {}", e),
                        code: Some("invalid_policy".to_string()),
                    }
                }
            }
        }

        ValidationResult::Ok
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let task = input
            .get("task")
            .or_else(|| input.get("prompt"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing task description".into()))?
            .to_string();

        let mode_str = input
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("parallel");

        let mode = match mode_str {
            "sequence" => TeamMode::Sequence,
            "dag" => TeamMode::Dag,
            _ => TeamMode::Parallel,
        };

        let model = context.model.clone();

        let target_project_name = input
            .get("project")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let (cwd_path, effective_project_label, custom_memory_store) = self
            .resolve_target_project(target_project_name.as_deref(), &context.cwd)
            .await?;

        // Deliverables produced in a target project must be cataloged in
        // that project's own store; the freshness/required-deliverable gates
        // below must consult the same store the executor will write to.
        let mut team_kit = self.kit.clone();
        if let Some(target_store) = self.catalog_store_for_target(&cwd_path).await {
            team_kit.catalog = Some(target_store);
        }
        if let Some(store) = custom_memory_store {
            team_kit.memory_store = Some(store);
        }

        // Build TeamConfig
        let team_id = format!("team-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let mut team = AgentTeam::new(team_id.clone(), task.clone())
            .with_mode(mode)
            .with_cwd(cwd_path.to_string_lossy().to_string());
        if let Some(hook) = input
            .get("on_completion")
            .or_else(|| input.get("on_finish"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            team.metadata.insert(
                crate::engine::wake::WAKE_COMPLETION_HOOK_KEY.to_string(),
                hook.to_string(),
            );
        }

        let budget_usd = self
            .kit
            .max_budget_usd
            .unwrap_or(self.config.max_total_budget_usd);
        team.budget = Some(TeamBudget {
            max_cost_usd: Some(budget_usd),
            max_tokens: None,
            max_time_secs: self.config.max_team_duration_secs,
        });

        let isolate_worktrees = input
            .get("isolate_worktrees")
            .and_then(|v| v.as_bool())
            .unwrap_or(self.config.isolate_worktrees);

        if isolate_worktrees {
            let merge_strategy = input
                .get("git_merge_strategy")
                .and_then(|v| v.as_str())
                .map(|s| match s {
                    "squash" => crate::engine::team::worktree::GitMergeStrategy::Squash,
                    _ => crate::engine::team::worktree::GitMergeStrategy::Commit,
                })
                .unwrap_or(self.config.git_merge_strategy);

            let custom_author = input
                .get("git_author")
                .and_then(|v| {
                    let name = v
                        .get("name")
                        .and_then(|n| n.as_str())
                        .map(|s| s.to_string());
                    let email = v
                        .get("email")
                        .and_then(|e| e.as_str())
                        .map(|s| s.to_string());
                    if name.is_some() || email.is_some() {
                        Some(crate::engine::team::worktree::GitAuthorConfig { name, email })
                    } else {
                        None
                    }
                })
                .or_else(|| self.config.git_author.clone());

            team.worktree = Some(crate::engine::team::worktree::WorktreeConfig {
                enabled: true,
                merge_strategy,
                git_author: custom_author,
                ..Default::default()
            });
        }

        // Top-level fleet routing defaults
        let top_affinity = input
            .get("node_affinity")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let top_caps: Vec<String> = input
            .get("required_capabilities")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let top_fallback = input
            .get("fallback_local")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Check if a template is requested
        if let Some(template_name) = input.get("template").and_then(|v| v.as_str()) {
            apply_template(&mut team, template_name, &task);
        } else if let Some(agents_val) = input.get("agents").and_then(|v| v.as_array()) {
            // User-specified custom sub-agents / custom DAG
            for (idx, agent_val) in agents_val.iter().enumerate() {
                let id = agent_val
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("agent-{}", idx + 1));
                let prompt = agent_val
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let role = agent_val
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&id)
                    .to_string();

                let mut sub_agent = SubAgent::new(id, prompt).with_name(role.clone());
                sub_agent.metadata.insert("role".to_string(), role);

                let node_affinity = agent_val
                    .get("node_affinity")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| top_affinity.clone());
                if let Some(aff) = node_affinity {
                    sub_agent = sub_agent.with_node_affinity(aff);
                }

                let agent_caps: Vec<String> = agent_val
                    .get("required_capabilities")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_else(|| top_caps.clone());
                if !agent_caps.is_empty() {
                    sub_agent = sub_agent.with_required_capabilities(agent_caps);
                }

                let fallback_local = agent_val
                    .get("fallback_local")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(top_fallback);
                sub_agent = sub_agent.with_fallback_local(fallback_local);

                if let Some(deps) = agent_val.get("dependencies").and_then(|v| v.as_array()) {
                    for dep in deps {
                        if let Some(dep_str) = dep.as_str() {
                            sub_agent = sub_agent.with_dependency(dep_str);
                        }
                    }
                }

                if let Some(tools) = agent_val.get("allowed_tools").and_then(|v| v.as_array()) {
                    let tool_list: Vec<&str> = tools.iter().filter_map(|v| v.as_str()).collect();
                    if !tool_list.is_empty() {
                        sub_agent
                            .metadata
                            .insert("allowed_tools".to_string(), tool_list.join(","));
                    }
                }

                if let Some(turns) = agent_val.get("max_turns").and_then(|v| v.as_u64()) {
                    sub_agent
                        .metadata
                        .insert("max_turns".to_string(), turns.to_string());
                }

                if let Some(tokens) = agent_val.get("max_tokens").and_then(|v| v.as_u64()) {
                    sub_agent
                        .metadata
                        .insert("max_tokens".to_string(), tokens.to_string());
                }

                if let Some(secs) = agent_val.get("timeout_secs").and_then(|v| v.as_u64()) {
                    sub_agent
                        .metadata
                        .insert("timeout_secs".to_string(), secs.to_string());
                }

                if let Some(out_file) = agent_val.get("output_file").and_then(|v| v.as_str()) {
                    sub_agent.output_file = Some(out_file.to_string());
                }

                // Issue #222: the inline agents[] list must carry `deliverables`
                // into the same SubAgent field the spec routes deserialize, so an
                // interactive dispatch gets the same CAS publication + sha-anchored
                // registration on remote runs. Same parse semantics as the
                // request-level list (strings only, blank entries dropped); absent
                // or empty stays no publication. Local runs ignore the list.
                sub_agent.deliverables =
                    crate::mesh::cas_publish::requested_deliverables(agent_val);

                team.add_agent(sub_agent);
            }
        } else {
            // Default / Legacy fallback: spawn parallel agent(s)
            let count = input
                .get("count")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .min(self.config.max_subagents_per_team as u64) as usize;

            if count <= 1 {
                let mut single = SubAgent::new("worker-1", task.clone()).with_name("Worker");
                single
                    .metadata
                    .insert("role".to_string(), "Worker".to_string());
                if let Some(ref aff) = top_affinity {
                    single = single.with_node_affinity(aff.clone());
                }
                if !top_caps.is_empty() {
                    single = single.with_required_capabilities(top_caps.clone());
                }
                single = single.with_fallback_local(top_fallback);
                team.add_agent(single);
            } else {
                for i in 1..=count {
                    let id = format!("worker-{}", i);
                    let mut agent = SubAgent::new(&id, format!("{} (sub-task {})", task, i))
                        .with_name(format!("Worker {}", i));
                    agent
                        .metadata
                        .insert("role".to_string(), format!("Worker {}", i));
                    if let Some(ref aff) = top_affinity {
                        agent = agent.with_node_affinity(aff.clone());
                    }
                    if !top_caps.is_empty() {
                        agent = agent.with_required_capabilities(top_caps.clone());
                    }
                    agent = agent.with_fallback_local(top_fallback);
                    team.add_agent(agent);
                }
            }
        }

        // Verify required deliverables gate (e.g. cross-project dependencies)
        if let Some(req_delivs) = input
            .get("required_deliverables")
            .and_then(|v| v.as_array())
        {
            if let Some(ref catalog) = team_kit.catalog {
                for req in req_delivs {
                    if let Some(urn_str) = req.as_str() {
                        let trimmed = urn_str.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match catalog.get(trimmed).await {
                            Some(_entry) => {
                                let status = catalog
                                    .check_freshness(trimmed, &cwd_path, None)
                                    .await
                                    .unwrap_or(crate::engine::catalog::FreshnessStatus::Fresh);
                                if !status.is_fresh() {
                                    return Err(ToolError::ExecutionFailed(format!(
                                        "Cannot execute team because required deliverable '{}' is stale: {:?}. Ensure the upstream deliverable is rebuilt and fresh before proceeding.",
                                        trimmed, status
                                    )));
                                }
                            }
                            None => {
                                return Err(ToolError::ExecutionFailed(format!(
                                    "Cannot execute team because required deliverable '{}' was not found in catalog. Ensure the upstream team or project has generated this deliverable.",
                                    trimmed
                                )));
                            }
                        }
                    }
                }
            } else if !req_delivs.is_empty() {
                return Err(ToolError::ExecutionFailed(
                    "Cannot verify required_deliverables because catalog is unavailable."
                        .to_string(),
                ));
            }
        }

        let if_stale = input
            .get("if_stale")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if if_stale {
            let mut output_files: Vec<String> = team
                .agents
                .iter()
                .filter_map(|a| {
                    a.output_file
                        .clone()
                        .or_else(|| a.metadata.get("output_file").cloned())
                })
                .collect();

            if let Some(delivs) = input.get("deliverables").and_then(|v| v.as_array()) {
                for d in delivs.iter().filter_map(|v| v.as_str()) {
                    output_files.push(d.to_string());
                }
            }

            output_files.sort();
            output_files.dedup();

            if !output_files.is_empty() {
                if let Some(ref catalog) = team_kit.catalog {
                    let mut all_fresh = true;
                    let mut fresh_files = Vec::new();
                    for rel_file in &output_files {
                        let path = std::path::Path::new(rel_file);
                        let p1 = path.strip_prefix(&cwd_path).unwrap_or(path);
                        let clean_p = p1.strip_prefix("./").unwrap_or(p1);
                        let freshness = match catalog
                            .find_freshness_by_path(clean_p, &cwd_path, None)
                            .await
                        {
                            Some(s) => Some(s),
                            None => catalog.find_freshness_by_path(path, &cwd_path, None).await,
                        };
                        match freshness {
                            Some(status) if status.is_fresh() => {
                                fresh_files.push(rel_file.clone());
                            }
                            _ => {
                                all_fresh = false;
                                break;
                            }
                        }
                    }

                    if all_fresh && fresh_files.len() == output_files.len() {
                        return Ok(ToolResult {
                            data: serde_json::json!({
                                "status": "skipped",
                                "message": "Team execution skipped: all target deliverable artifacts are already fresh.",
                                "team_id": team.id,
                                "mode": team.mode.to_string(),
                                "deliverables": fresh_files,
                            }),
                            is_error: false,
                        });
                    }
                }
            }
        }

        // Anti-forkbomb guarantee: Sub-agents NEVER inherit TeamTool, AgentTool, or ToolSearchTool.
        // We pass tools to TeamExecutor using resolve_without:
        let subagent_tools =
            self.tools
                .resolve_without(&["TeamTool", "AgentTool", "ToolSearchTool"]);

        let policy = build_team_policy(&self.config, &input);

        // Budget telemetry has no live TeamEvent sink on this path (the
        // daemon has no team cockpit attached to a tool call), so the
        // executor's event stream is drained into a buffer and surfaced in
        // this tool's output instead.
        let (event_tx, event_rx) = tokio::sync::broadcast::channel(64);
        let warnings: Arc<std::sync::Mutex<Vec<(String, String)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let drainer = tokio::spawn(Self::drain_team_events(event_rx, Arc::clone(&warnings)));

        let executor = TeamExecutor::with_policy(
            Arc::clone(&self.api_client),
            subagent_tools,
            cwd_path.clone(),
            model,
            policy,
            team_kit,
        )
        .with_telemetry_emit(self.config.telemetry_emit)
        .with_event_sender(event_tx);

        // Execute team
        let result = executor.execute(team).await;
        drop(executor);
        // All senders are gone; the drainer exits after flushing what it saw.
        let _ = drainer.await;
        let budget_warnings = warnings.lock().map(|w| w.clone()).unwrap_or_default();

        // Format user-facing output
        let status_emoji = if result.success { "✅" } else { "❌" };
        let proj_badge = if let Some(ref lbl) = effective_project_label {
            format!(" [{}]", lbl)
        } else if let Some(ref p) = target_project_name {
            format!(" [{}]", p)
        } else {
            String::new()
        };
        let mut output = format!(
            "### {} Team Execution Result [{}{}]\n\n\
             - **Status:** {}\n\
             - **Mode:** {}\n\
             - **Duration:** {:.2}s\n\
             - **Total Tokens:** {}\n\
             - **Total Cost:** ${:.4}\n\n\
             #### Agent Outcomes:\n",
            status_emoji,
            result.team.id,
            proj_badge,
            result.team.status,
            result.team.mode,
            result.duration_ms as f64 / 1000.0,
            result.team.total_tokens,
            result.team.total_cost_usd,
        );

        for agent in &result.team.agents {
            let agent_icon = match agent.status {
                SubAgentStatus::Completed => "✅",
                SubAgentStatus::Failed => "❌",
                SubAgentStatus::Skipped => "⏭️",
                _ => "⏳",
            };
            let locality_badge = if let Some(loc) = agent.metadata.get("execution_locality") {
                if loc == "remote" {
                    let alias = agent
                        .metadata
                        .get("executing_node_alias")
                        .map(|s| s.as_str())
                        .unwrap_or("remote");
                    let urn = agent
                        .metadata
                        .get("executing_node_urn")
                        .map(|s| s.as_str())
                        .unwrap_or("");
                    let attestation = agent
                        .metadata
                        .get("attestation_status")
                        .map(|s| s.as_str())
                        .unwrap_or("unverified");
                    format!(
                        " [Locality: Remote @ {} ({}) | Attestation: {}]",
                        alias, urn, attestation
                    )
                } else {
                    " [Locality: Local]".to_string()
                }
            } else if let Some(fb) = agent.metadata.get("affinity_fallback_local") {
                format!(" [Locality: Local (Fallback: {})]", fb)
            } else {
                String::new()
            };
            output.push_str(&format!(
                "\n**{} [{}] ({})**{}\n",
                agent_icon, agent.id, agent.name, locality_badge
            ));
            if agent
                .metadata
                .get("budget_exhausted")
                .map(|v| v == "true")
                .unwrap_or(false)
            {
                output.push_str(
                    "*💸 Budget exhausted mid-task — the agent spent its limit before finishing; \
                     re-dispatch the remaining handoff steps with a raised policy.*\n",
                );
            }
            if let Some(ref res) = agent.result {
                output.push_str(&format!("{}\n", res.trim()));
            } else if let Some(ref err) = agent.error {
                output.push_str(&format!("*Error:* {}\n", err));
            }
        }

        if !budget_warnings.is_empty() {
            output.push_str("\n#### Budget Pressure During Run:\n");
            for (agent_id, message) in &budget_warnings {
                output.push_str(&format!("- **{}**: {}\n", agent_id, message));
            }
        }

        if !result.team.shared_state.data.is_empty() {
            output.push_str("\n#### Shared State Key-Values:\n");
            for (k, v) in &result.team.shared_state.data {
                if !k.starts_with("agent_") && k != "error" {
                    output.push_str(&format!("- `{}`: {}\n", k, v));
                }
            }
        }

        if let Some(ref err) = result.error {
            output.push_str(&format!("\n⚠️ **Team Error:** {}\n", err));
        }

        let mut data_obj = json!({
            "content": output,
            "team_id": result.team.id,
            "success": result.success,
            "duration_ms": result.duration_ms,
            "total_tokens": result.team.total_tokens,
            "total_cost_usd": result.team.total_cost_usd,
            "status": result.team.status.to_string(),
            "target_cwd": cwd_path.to_string_lossy(),
        });
        // Structured signal for orchestrators: which agents died at their
        // resource budget (re-dispatch surgically instead of blind).
        let budget_exhausted_agents: Vec<&str> = result
            .team
            .agents
            .iter()
            .filter(|a| {
                a.metadata
                    .get("budget_exhausted")
                    .map(|v| v == "true")
                    .unwrap_or(false)
            })
            .map(|a| a.id.as_str())
            .collect();
        if !budget_exhausted_agents.is_empty() {
            data_obj["budget_exhausted_agents"] = json!(budget_exhausted_agents);
        }
        if !budget_warnings.is_empty() {
            data_obj["budget_warnings"] = json!(budget_warnings
                .iter()
                .map(|(agent_id, message)| json!({"agent_id": agent_id, "message": message}))
                .collect::<Vec<_>>());
        }
        if let Some(ref p) = effective_project_label
            .as_ref()
            .or(target_project_name.as_ref())
        {
            data_obj["project"] = json!(p);
        }

        Ok(ToolResult {
            data: data_obj,
            is_error: !result.success,
        })
    }
}

/// Per-call policy overrides accepted in the TeamTool `policy` input.
/// Keys left out keep the value derived from the `teams` config. Unknown
/// keys are rejected so prompt-generated typos fail validation instead of
/// silently doing nothing.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamPolicyOverride {
    max_tokens_per_agent: Option<u64>,
    max_cost_per_agent: Option<f64>,
    agent_timeout_secs: Option<u64>,
}

impl TeamTool {
    /// Drain the executor's team events while a run is in flight, keeping
    /// only budget telemetry (`AgentProgress` carries the 50/75/90%
    /// warnings relayed from sub-agent `SystemWarning`s). Bounded so a
    /// noisy run cannot bloat the tool output.
    async fn drain_team_events(
        mut rx: tokio::sync::broadcast::Receiver<TeamEvent>,
        buffer: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    ) {
        const MAX_ENTRIES: usize = 20;
        loop {
            match rx.recv().await {
                Ok(TeamEvent::AgentProgress {
                    agent_id, status, ..
                }) => {
                    if let Ok(mut buf) = buffer.lock() {
                        if buf.len() < MAX_ENTRIES {
                            buf.push((agent_id, status));
                        }
                    }
                }
                Ok(_) => {}
                // Overrun only drops events we already capped; keep draining.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}

/// Resolve the effective TeamPolicy for one TeamTool call: the `teams`
/// config provides the baseline (turns, tokens, cost, timeout) and the tool
/// input's `max_turns` / `policy` object override it per call.
fn build_team_policy(
    config: &TeamsConfig,
    input: &Value,
) -> crate::engine::team::policy::TeamPolicy {
    let mut policy = crate::engine::team::policy::TeamPolicy {
        max_turns_per_agent: input
            .get("max_turns")
            .and_then(|v| v.as_u64())
            .map(|t| t as u32)
            .unwrap_or(config.default_turn_limit),
        max_tokens_per_agent: config.max_tokens_per_agent,
        max_cost_per_agent: config.max_cost_per_agent,
        agent_timeout_secs: config.agent_timeout_secs,
        tool_whitelist: Default::default(),
        tool_blacklist: Default::default(),
    };

    if let Some(override_val) = input.get("policy").filter(|v| v.is_object()) {
        if let Ok(ov) = serde_json::from_value::<TeamPolicyOverride>(override_val.clone()) {
            if let Some(tokens) = ov.max_tokens_per_agent {
                policy.max_tokens_per_agent = Some(tokens);
            }
            if let Some(cost) = ov.max_cost_per_agent {
                // One agent must not out-spend the whole team: the per-call
                // override can raise the per-agent cap, but never above the
                // configured team-total ceiling.
                policy.max_cost_per_agent = Some(match config.max_total_budget_usd {
                    ceiling if ceiling > 0.0 => cost.min(ceiling),
                    _ => cost,
                });
            }
            if let Some(secs) = ov.agent_timeout_secs.filter(|secs| *secs > 0) {
                policy.agent_timeout_secs = secs;
            }
        }
    }

    policy
}

/// Applies a pre-configured team archetype template to an AgentTeam.
fn apply_template(team: &mut AgentTeam, template_name: &str, task: &str) {
    match template_name {
        "software_audit" => {
            team.mode = TeamMode::Dag;
            let mut sec = SubAgent::new(
                "sec_auditor",
                format!("Audit security, secrets, and auth mechanisms for: {}", task),
            )
            .with_name("Security Auditor");
            sec.metadata
                .insert("role".to_string(), "Security Auditor".to_string());

            let mut perf = SubAgent::new(
                "perf_profiler",
                format!(
                    "Profile performance bottlenecks, async blocking, and allocations for: {}",
                    task
                ),
            )
            .with_name("Performance Profiler");
            perf.metadata
                .insert("role".to_string(), "Performance Profiler".to_string());

            let mut qa = SubAgent::new(
                "qa_auditor",
                format!(
                    "Audit test coverage and missing regression tests for: {}",
                    task
                ),
            )
            .with_name("QA Auditor");
            qa.metadata
                .insert("role".to_string(), "QA Auditor".to_string());

            let mut synth = SubAgent::new(
                "synthesizer",
                "Synthesize findings from sec_auditor, perf_profiler, and qa_auditor into a prioritized report.",
            )
            .with_name("Lead Architect")
            .with_dependency("sec_auditor")
            .with_dependency("perf_profiler")
            .with_dependency("qa_auditor");
            synth
                .metadata
                .insert("role".to_string(), "Lead Architect".to_string());

            team.add_agent(sec);
            team.add_agent(perf);
            team.add_agent(qa);
            team.add_agent(synth);
        }
        "refactor_analysis" => {
            team.mode = TeamMode::Sequence;
            let mut analyzer = SubAgent::new(
                "analyzer",
                format!(
                    "Analyze current structure, call sites, and contracts for: {}",
                    task
                ),
            )
            .with_name("Structure Analyzer");
            analyzer
                .metadata
                .insert("role".to_string(), "Structure Analyzer".to_string());

            let mut planner = SubAgent::new(
                "planner",
                "Review analyzer findings and design step-by-step refactoring plan.",
            )
            .with_name("Refactor Planner");
            planner
                .metadata
                .insert("role".to_string(), "Refactor Planner".to_string());

            team.add_agent(analyzer);
            team.add_agent(planner);
        }
        "test_coverage" => {
            team.mode = TeamMode::Sequence;
            let mut runner = SubAgent::new(
                "runner",
                format!(
                    "Analyze existing tests and identify untested logic, missing edge cases, or gaps for: {}",
                    task
                ),
            )
            .with_name("Test Gap Analyzer");
            runner
                .metadata
                .insert("role".to_string(), "Test Gap Analyzer".to_string());

            let mut author = SubAgent::new(
                "author",
                "Review identified test gaps from runner and produce unit/regression test specifications and code.",
            )
            .with_name("Test Author");
            author
                .metadata
                .insert("role".to_string(), "Test Author".to_string());

            team.add_agent(runner);
            team.add_agent(author);
        }
        _ => {
            let mut worker = SubAgent::new("worker-1", task.to_string()).with_name("Worker");
            worker
                .metadata
                .insert("role".to_string(), "Worker".to_string());
            team.add_agent(worker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::trait_def::{Tool, ToolContext};

    /// Regression: TeamTool clones the kit at construction — BEFORE the mesh
    /// server starts in main — and the executor is built from that clone per
    /// team dispatch. Mesh handles bound afterwards (main.rs late-bind) must
    /// still reach `remote_dispatch_handles()` through the shared cell;
    /// previously the clone froze `mesh_peers`/`remote_dispatcher`/`mesh_server`
    /// as `None` forever, so every remote-pinned agent resolved
    /// `reachable=false` despite live peer sessions.
    #[test]
    fn team_tool_kit_late_binds_mesh_handles_for_executor() {
        use async_trait::async_trait;
        struct NoopDispatcher;
        #[async_trait]
        impl crate::tools::builtins::remote_proxy::RemoteToolDispatcher for NoopDispatcher {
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

        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        // Construction-order mirror: TeamTool takes its own clone first.
        let tool = TeamTool::new_with_full_tools(Arc::clone(&client), vec![], kit.clone());
        let executor = crate::engine::team::TeamExecutor::new(
            client,
            vec![],
            std::env::temp_dir(),
            "test-model".to_string(),
            tool.kit.clone(),
        );

        // Pre-bind: no dispatcher visible (the frozen-None production bug).
        let (disp, _peers, _server) = executor.remote_dispatch_handles();
        assert!(disp.is_none());

        // main.rs binds AFTER the server starts, on the original kit only.
        kit.mesh
            .set_remote_dispatcher(Some(std::sync::Arc::new(NoopDispatcher)));

        // The executor built from the earlier clone now sees the handle.
        let (disp, _peers, _server) = executor.remote_dispatch_handles();
        assert!(disp.is_some());
    }

    fn make_api_client() -> Arc<UnifiedClient> {
        Arc::new(UnifiedClient::new_anthropic(
            crate::api::client::ApiClientConfig {
                api_key: "test-key".to_string(),
                base_url: None,
                max_retries: None,
                api_path: None,
            },
        ))
    }

    fn make_context() -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd: std::path::PathBuf::from("/tmp"),
            model: "test-model".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    struct DummyTool {
        name: &'static str,
    }

    #[async_trait]
    impl Tool for DummyTool {
        fn name(&self) -> &str {
            self.name
        }
        fn prompt(&self) -> String {
            "dummy tool".to_string()
        }
        fn input_schema(&self) -> JsonSchema {
            JsonSchema {
                schema_type: "object".into(),
                properties: None,
                required: None,
                description: None,
            }
        }
        fn is_read_only(&self, _input: &Value) -> bool {
            true
        }
        fn is_concurrency_safe(&self, _input: &Value) -> bool {
            true
        }
        async fn call(
            &self,
            _input: Value,
            _context: &ToolContext,
            _progress: &dyn ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult {
                data: json!({"dummy": true}),
                is_error: false,
            })
        }
    }

    #[test]
    fn test_team_tool_schema_and_aliases() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);

        assert_eq!(tool.name(), "TeamTool");
        assert!(tool.aliases().contains(&"AgentTool"));
        assert!(tool.aliases().contains(&"Agent"));
        assert!(tool.aliases().contains(&"Team"));
        assert!(!tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));

        let schema = tool.input_schema();
        let props = schema.properties.unwrap();
        assert!(props.get("task").is_some());
        assert!(props.get("mode").is_some());
        assert!(props.get("agents").is_some());
        assert!(props.get("template").is_some());
    }

    #[tokio::test]
    async fn test_team_tool_validation() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let ctx = make_context();

        // Missing both task and prompt
        let res = tool.validate_input(&json!({}), &ctx).await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Empty task
        let res = tool.validate_input(&json!({"task": "  "}), &ctx).await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Valid task
        let res = tool
            .validate_input(&json!({"task": "Audit auth"}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Ok));

        // Valid legacy prompt
        let res = tool
            .validate_input(&json!({"prompt": "Find bugs"}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Ok));

        // Invalid mode
        let res = tool
            .validate_input(&json!({"task": "X", "mode": "invalid"}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Count exceeds max_subagents
        let res = tool
            .validate_input(&json!({"task": "X", "count": 20}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Disabled in config
        let disabled_tool = tool.with_teams_config(TeamsConfig {
            enabled: false,
            ..Default::default()
        });
        let res = disabled_tool
            .validate_input(&json!({"task": "X"}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));
    }

    #[test]
    fn test_team_tool_anti_forkbomb_filter() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(DummyTool {
                name: "FileReadTool",
            }),
            Arc::new(DummyTool { name: "TeamTool" }),
            Arc::new(DummyTool { name: "AgentTool" }),
            Arc::new(DummyTool {
                name: "ToolSearchTool",
            }),
        ];

        let tool = TeamTool::new_with_full_tools(client, tools, kit);
        let resolved = tool
            .tools
            .resolve_without(&["TeamTool", "AgentTool", "ToolSearchTool"]);

        let resolved_names: Vec<&str> = resolved.iter().map(|t| t.name()).collect();
        assert_eq!(resolved_names, vec!["FileReadTool"]);
        assert!(!resolved_names.contains(&"TeamTool"));
        assert!(!resolved_names.contains(&"AgentTool"));
        assert!(!resolved_names.contains(&"ToolSearchTool"));
    }

    #[test]
    fn test_apply_template_software_audit() {
        let mut team = AgentTeam::new("team-test", "Audit auth module");
        apply_template(&mut team, "software_audit", "Audit auth module");

        assert_eq!(team.mode, TeamMode::Dag);
        assert_eq!(team.agents.len(), 4);
        assert_eq!(team.agents[0].id, "sec_auditor");
        assert_eq!(team.agents[1].id, "perf_profiler");
        assert_eq!(team.agents[2].id, "qa_auditor");
        assert_eq!(team.agents[3].id, "synthesizer");
        assert_eq!(team.agents[3].dependencies.len(), 3);
    }

    #[tokio::test]
    async fn test_team_tool_resolves_target_project_cwd() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("projects.json");
        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            file,
        ));

        let mock_backend = temp.path().join("mock_backend");
        std::fs::create_dir_all(&mock_backend).unwrap();

        reg.register(
            mock_backend.to_string_lossy().to_string(),
            "Backend API".to_string(),
        )
        .await
        .unwrap();

        let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_project_registry(reg);

        let caller_cwd = std::path::PathBuf::from("/caller/cwd");

        // 1. Target project resolves to registered project cwd
        let (resolved_cwd, label, store) = tool
            .resolve_target_project(Some("Backend API"), &caller_cwd)
            .await
            .unwrap();

        assert_eq!(resolved_cwd, mock_backend);
        assert_eq!(label, Some("Backend API".to_string()));
        assert!(store.is_some());

        // 2. Target project resolves by basename
        let (resolved_cwd2, _, _) = tool
            .resolve_target_project(Some("mock_backend"), &caller_cwd)
            .await
            .unwrap();
        assert_eq!(resolved_cwd2, mock_backend);
    }

    #[tokio::test]
    async fn test_team_tool_defaults_to_caller_cwd() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);

        let caller_cwd = std::path::PathBuf::from("/workspace/default-app");
        let (resolved_cwd, label, store) = tool
            .resolve_target_project(None, &caller_cwd)
            .await
            .unwrap();

        assert_eq!(resolved_cwd, caller_cwd);
        assert!(label.is_none());
        assert!(store.is_none());
    }

    #[tokio::test]
    async fn test_team_tool_resolves_home_target() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);

        let caller_cwd = std::path::PathBuf::from("/workspace/default-app");
        let (resolved_cwd, label, store) = tool
            .resolve_target_project(Some("home"), &caller_cwd)
            .await
            .unwrap();

        let expected_home = crate::engine::session_persistence::default_home_workspace_dir();
        assert_eq!(resolved_cwd, expected_home);
        assert_eq!(label, Some("Home HQ".to_string()));
        assert!(store.is_some());
    }

    #[tokio::test]
    async fn test_team_tool_home_auto_resolves_single_project() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();

        let temp_dir = tempfile::tempdir().unwrap();
        let reg_file = temp_dir.path().join("projects.json");
        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            reg_file,
        ));

        let mock_backend = temp_dir.path().join("backend");
        std::fs::create_dir_all(&mock_backend).unwrap();

        reg.register(
            mock_backend.to_string_lossy().to_string(),
            "Backend Service".to_string(),
        )
        .await
        .unwrap();

        let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_project_registry(reg);

        let home_workspace = temp_dir.path().join(".baoclaw").join("workspace");
        std::fs::create_dir_all(&home_workspace).unwrap();

        // Calling from Home Base without project parameter auto-resolves the single registered project
        let (resolved_cwd, label, store) = tool
            .resolve_target_project(None, &home_workspace)
            .await
            .unwrap();

        assert_eq!(resolved_cwd, mock_backend);
        assert_eq!(label, Some("Backend Service".to_string()));
        assert!(store.is_some());
    }

    #[tokio::test]
    async fn test_team_tool_home_fails_fast_on_multiple_projects() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();

        let temp_dir = tempfile::tempdir().unwrap();
        let reg_file = temp_dir.path().join("projects.json");
        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            reg_file,
        ));

        let mock_p1 = temp_dir.path().join("project1");
        let mock_p2 = temp_dir.path().join("project2");
        std::fs::create_dir_all(&mock_p1).unwrap();
        std::fs::create_dir_all(&mock_p2).unwrap();

        reg.register(
            mock_p1.to_string_lossy().to_string(),
            "Project 1".to_string(),
        )
        .await
        .unwrap();
        reg.register(
            mock_p2.to_string_lossy().to_string(),
            "Project 2".to_string(),
        )
        .await
        .unwrap();

        let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_project_registry(reg);

        let home_workspace = temp_dir.path().join(".baoclaw").join("workspace");
        std::fs::create_dir_all(&home_workspace).unwrap();

        // Calling from Home Base without project parameter fails fast with actionable error
        let err = match tool.resolve_target_project(None, &home_workspace).await {
            Err(e) => e,
            Ok(_) => panic!("Expected error from multiple projects in Home Base"),
        };

        match err {
            ToolError::ExecutionFailed(msg) => {
                assert!(
                    msg.contains("Cannot dispatch team from Home Base without a target project")
                );
                assert!(msg.contains("Multiple projects are registered"));
                assert!(msg.contains("ProjectTool(operation: 'list')"));
            }
            other => panic!("Expected ToolError::ExecutionFailed, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_team_tool_home_fails_fast_on_empty_registry() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();

        let temp_dir = tempfile::tempdir().unwrap();
        let reg_file = temp_dir.path().join("projects.json");
        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            reg_file,
        ));

        let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_project_registry(reg);

        let home_workspace = temp_dir.path().join(".baoclaw").join("workspace");
        std::fs::create_dir_all(&home_workspace).unwrap();

        // Calling from Home Base with 0 projects fails fast
        let err = match tool.resolve_target_project(None, &home_workspace).await {
            Err(e) => e,
            Ok(_) => panic!("Expected error from empty registry in Home Base"),
        };

        match err {
            ToolError::ExecutionFailed(msg) => {
                assert!(msg.contains("No projects are registered in BaoClaw"));
                assert!(msg.contains("ProjectTool(operation: 'register'"));
            }
            other => panic!("Expected ToolError::ExecutionFailed, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_multiproject_concurrent_teams_hermetic_isolation() {
        let temp_root = tempfile::tempdir().unwrap();
        let dir_a = temp_root.path().join("project_a");
        let dir_b = temp_root.path().join("project_b");
        std::fs::create_dir_all(dir_a.join(".baoclaw")).unwrap();
        std::fs::create_dir_all(dir_b.join(".baoclaw")).unwrap();

        let mem_path_a = dir_a.join(".baoclaw").join("memory.jsonl");
        let mem_path_b = dir_b.join(".baoclaw").join("memory.jsonl");

        let store_a = Arc::new(crate::engine::memory::MemoryStore::load_with_path(
            mem_path_a.clone(),
        ));
        let store_b = Arc::new(crate::engine::memory::MemoryStore::load_with_path(
            mem_path_b.clone(),
        ));

        // Concurrently append memory in both projects
        let store_a_clone = store_a.clone();
        let handle_a = tokio::spawn(async move {
            store_a_clone
                .add(
                    "Auth module migrated to v2".to_string(),
                    crate::engine::memory::store::MemoryCategory::Fact,
                    "test".to_string(),
                )
                .await
                .unwrap();
        });

        let store_b_clone = store_b.clone();
        let handle_b = tokio::spawn(async move {
            store_b_clone
                .add(
                    "Frontend login form redesign".to_string(),
                    crate::engine::memory::store::MemoryCategory::Fact,
                    "test".to_string(),
                )
                .await
                .unwrap();
        });

        let _ = tokio::join!(handle_a, handle_b);

        // Verify Project A has only its own memory
        let entries_a = store_a.list().await;
        assert_eq!(entries_a.len(), 1);
        assert_eq!(entries_a[0].content, "Auth module migrated to v2");

        // Verify Project B has only its own memory
        let entries_b = store_b.list().await;
        assert_eq!(entries_b.len(), 1);
        assert_eq!(entries_b[0].content, "Frontend login form redesign");

        // Assert zero file cross-talk
        let content_a = std::fs::read_to_string(&mem_path_a).unwrap();
        let content_b = std::fs::read_to_string(&mem_path_b).unwrap();
        assert!(!content_a.contains("Frontend login form"));
        assert!(!content_b.contains("Auth module migrated"));
    }

    #[test]
    fn test_apply_template_test_coverage() {
        let mut team = AgentTeam::new("team-cov", "Audit tests");
        apply_template(&mut team, "test_coverage", "memory persistence");
        assert_eq!(team.mode, TeamMode::Sequence);
        assert_eq!(team.agents.len(), 2);
        assert_eq!(team.agents[0].id, "runner");
        assert_eq!(team.agents[1].id, "author");
    }

    #[test]
    fn test_team_tool_schema_includes_output_file_and_if_stale() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let schema = tool.input_schema();
        let properties = schema.properties.expect("properties present");
        assert!(properties.get("if_stale").is_some());
        assert!(properties.get("deliverables").is_some());
        let agents_prop = properties.get("agents").expect("agents present");
        let items_prop = agents_prop.get("items").expect("items present");
        let item_props = items_prop
            .get("properties")
            .expect("agent properties present");
        assert!(item_props.get("output_file").is_some());
    }

    /// Post-#222 alignment (mirrors the #220 `schema_exposes_deliverables_contract`
    /// pin on subagent_task): the interactive TeamTool agents[] schema must EXPOSE
    /// the per-agent `deliverables` field now that the inline parser threads it
    /// into the same SubAgent field the spec routes deserialize. Pinned both ways:
    /// the field and its relative-path/CAS semantics are REQUIRED to appear, and
    /// the absent/empty list must keep meaning no publication.
    #[test]
    fn teamtool_schema_exposes_agent_deliverables_contract() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let properties = tool.input_schema().properties.expect("properties present");
        let item_props = properties
            .get("agents")
            .and_then(|a| a.get("items"))
            .and_then(|i| i.get("properties"))
            .expect("agent item properties present");
        let deliverables = item_props
            .get("deliverables")
            .expect("TeamTool agents[] schema must expose 'deliverables'");
        assert_eq!(
            deliverables["type"], "array",
            "deliverables is a list of relative paths"
        );
        assert_eq!(
            deliverables["items"]["type"], "string",
            "each entry is a relative path string"
        );
        let desc = deliverables["description"].as_str().unwrap_or_default();
        assert!(
            desc.contains("RELATIVE"),
            "paths are workspace-relative: {desc}"
        );
        assert!(
            desc.contains("CAS store"),
            "the CAS publication contract stays documented: {desc}"
        );
        assert!(
            desc.contains("{path, urn, sha256}"),
            "the manifest shape the response returns must stay documented: {desc}"
        );
        assert!(
            desc.contains("no publication"),
            "absent/empty list must keep meaning no publication: {desc}"
        );
    }

    #[test]
    fn test_team_tool_schema_includes_policy_and_per_agent_budget_fields() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let properties = tool.input_schema().properties.expect("properties present");

        let policy_prop = properties.get("policy").expect("policy present");
        let policy_keys = policy_prop.get("properties").expect("policy keys present");
        assert!(policy_keys.get("max_tokens_per_agent").is_some());
        assert!(policy_keys.get("max_cost_per_agent").is_some());
        assert!(policy_keys.get("agent_timeout_secs").is_some());

        let agent_props = properties
            .get("agents")
            .and_then(|a| a.get("items"))
            .and_then(|i| i.get("properties"))
            .expect("agent item properties present");
        assert!(agent_props.get("max_tokens").is_some());
        assert!(agent_props.get("timeout_secs").is_some());
    }

    #[test]
    fn test_build_team_policy_config_baseline_and_input_override() {
        let config = TeamsConfig {
            default_turn_limit: 20,
            max_tokens_per_agent: Some(400_000),
            max_cost_per_agent: Some(2.0),
            agent_timeout_secs: 1800,
            ..Default::default()
        };

        // No input: config baseline wins.
        let policy = build_team_policy(&config, &json!({}));
        assert_eq!(policy.max_turns_per_agent, 20);
        assert_eq!(policy.max_tokens_per_agent, Some(400_000));
        assert_eq!(policy.max_cost_per_agent, Some(2.0));
        assert_eq!(policy.agent_timeout_secs, 1800);

        // Input max_turns + policy object override per call; untouched
        // keys keep the config value.
        let input = json!({
            "max_turns": 30,
            "policy": { "max_tokens_per_agent": 250_000 }
        });
        let policy = build_team_policy(&config, &input);
        assert_eq!(policy.max_turns_per_agent, 30);
        assert_eq!(policy.max_tokens_per_agent, Some(250_000));
        assert_eq!(policy.max_cost_per_agent, Some(2.0));
        assert_eq!(policy.agent_timeout_secs, 1800);

        // Default config: no token cap, $1 cost, 900s timeout.
        let policy = build_team_policy(&TeamsConfig::default(), &json!({}));
        assert_eq!(policy.max_tokens_per_agent, None);
        assert_eq!(policy.max_cost_per_agent, Some(1.0));
        assert_eq!(policy.agent_timeout_secs, 900);
    }

    #[tokio::test]
    async fn test_team_tool_policy_validation() {
        let client = make_api_client();
        let kit = crate::engine::kit::HeadlessEngineKit::for_test();
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let ctx = make_context();

        // Valid policy passes
        let res = tool
            .validate_input(
                &json!({"task": "X", "policy": {"max_tokens_per_agent": 400_000, "agent_timeout_secs": 1800}}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Ok));

        // Non-object policy rejected
        let res = tool
            .validate_input(&json!({"task": "X", "policy": 5}), &ctx)
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Zero timeout rejected
        let res = tool
            .validate_input(
                &json!({"task": "X", "policy": {"agent_timeout_secs": 0}}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Negative cost rejected
        let res = tool
            .validate_input(
                &json!({"task": "X", "policy": {"max_cost_per_agent": -1.0}}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Unknown keys rejected by serde (typo protection)
        let res = tool
            .validate_input(
                &json!({"task": "X", "policy": {"max_tokens_per_agent_typo": 10}}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Zero per-agent budget overrides rejected (would kill the agent at
        // its first budget check)
        let res = tool
            .validate_input(
                &json!({"task": "X", "agents": [{"name": "a", "prompt": "p", "max_tokens": 0}]}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        let res = tool
            .validate_input(
                &json!({"task": "X", "agents": [{"name": "a", "prompt": "p", "timeout_secs": 0}]}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Invalid { .. }));

        // Positive per-agent overrides pass
        let res = tool
            .validate_input(
                &json!({"task": "X", "agents": [{"name": "a", "prompt": "p", "max_tokens": 400_000, "timeout_secs": 1800}]}),
                &ctx,
            )
            .await;
        assert!(matches!(res, ValidationResult::Ok));
    }

    #[tokio::test]
    async fn test_team_tool_if_stale_skips_when_fresh() {
        let temp = tempfile::tempdir().unwrap();
        let cat_file = temp.path().join(".baoclaw").join("catalog.jsonl");
        tokio::fs::create_dir_all(cat_file.parent().unwrap())
            .await
            .unwrap();
        let store = Arc::new(
            crate::engine::catalog::CatalogStore::open(&cat_file)
                .await
                .unwrap(),
        );

        let report_path = temp.path().join("docs").join("report.md");
        tokio::fs::create_dir_all(report_path.parent().unwrap())
            .await
            .unwrap();
        let content = b"# Security Report";
        tokio::fs::write(&report_path, content).await.unwrap();
        let content_hash = crate::engine::catalog::IndexEntry::compute_sha256(content);

        let rel_path = std::path::PathBuf::from("docs/report.md");
        let entry = crate::engine::catalog::IndexEntry {
            urn: "urn:baoclaw:artifact:test-app:report".into(),
            category: crate::engine::catalog::IndexCategory::Artifact,
            name: "report.md".into(),
            relative_path: rel_path,
            content_hash,
            size_bytes: content.len() as u64,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: crate::engine::catalog::Provenance {
                project_slug: "test-app".into(),
                ..Default::default()
            },
            metadata: serde_json::json!({}),
        };
        store.insert(entry).await.unwrap();

        let client = make_api_client();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.catalog = Some(store);

        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let mut ctx = make_context();
        ctx.cwd = temp.path().to_path_buf();

        let input = serde_json::json!({
            "task": "Security audit",
            "mode": "sequence",
            "if_stale": true,
            "agents": [
                {
                    "id": "auditor",
                    "prompt": "Run audit",
                    "output_file": "docs/report.md"
                }
            ]
        });

        struct NoopProgress;
        #[async_trait::async_trait]
        impl ProgressSender for NoopProgress {
            async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
        }

        let dummy_progress = NoopProgress;
        let res = tool.call(input, &ctx, &dummy_progress).await.unwrap();
        assert_eq!(
            res.data.get("status").and_then(|v| v.as_str()),
            Some("skipped")
        );
    }

    #[tokio::test]
    async fn test_team_tool_if_stale_skips_with_top_level_deliverables() {
        let temp = tempfile::tempdir().unwrap();
        let cat_file = temp.path().join(".baoclaw").join("catalog.jsonl");
        tokio::fs::create_dir_all(cat_file.parent().unwrap())
            .await
            .unwrap();
        let store = Arc::new(
            crate::engine::catalog::CatalogStore::open(&cat_file)
                .await
                .unwrap(),
        );

        let report_path = temp.path().join("docs").join("report.md");
        tokio::fs::create_dir_all(report_path.parent().unwrap())
            .await
            .unwrap();
        let content = b"# Security Report";
        tokio::fs::write(&report_path, content).await.unwrap();
        let content_hash = crate::engine::catalog::IndexEntry::compute_sha256(content);

        let rel_path = std::path::PathBuf::from("docs/report.md");
        let entry = crate::engine::catalog::IndexEntry {
            urn: "urn:baoclaw:artifact:test-app:report".into(),
            category: crate::engine::catalog::IndexCategory::Artifact,
            name: "report.md".into(),
            relative_path: rel_path,
            content_hash,
            size_bytes: content.len() as u64,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: crate::engine::catalog::Provenance {
                project_slug: "test-app".into(),
                ..Default::default()
            },
            metadata: serde_json::json!({}),
        };
        store.insert(entry).await.unwrap();

        let client = make_api_client();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.catalog = Some(store);

        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let mut ctx = make_context();
        ctx.cwd = temp.path().to_path_buf();

        // Pass top-level deliverables list with template
        let input = serde_json::json!({
            "task": "Security audit",
            "template": "refactor_analysis",
            "if_stale": true,
            "deliverables": ["docs/report.md"]
        });

        struct NoopProgress;
        #[async_trait::async_trait]
        impl ProgressSender for NoopProgress {
            async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
        }

        let dummy_progress = NoopProgress;
        let res = tool.call(input, &ctx, &dummy_progress).await.unwrap();
        assert_eq!(
            res.data.get("status").and_then(|v| v.as_str()),
            Some("skipped")
        );
        let deliverables = res
            .data
            .get("deliverables")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(deliverables.len(), 1);
        assert_eq!(deliverables[0].as_str(), Some("docs/report.md"));
    }

    #[test]
    fn test_build_team_policy_clamps_cost_to_team_total() {
        let config = TeamsConfig {
            max_total_budget_usd: 2.0,
            max_tokens_per_agent: None,
            max_cost_per_agent: Some(1.0),
            agent_timeout_secs: 900,
            ..Default::default()
        };

        // A per-call override may raise the per-agent cap, but never above
        // the configured team-total ceiling: one agent must not out-spend
        // the whole team.
        let policy = build_team_policy(&config, &json!({"policy": {"max_cost_per_agent": 50.0}}));
        assert_eq!(policy.max_cost_per_agent, Some(2.0));

        // Raising within the ceiling is allowed.
        let policy = build_team_policy(&config, &json!({"policy": {"max_cost_per_agent": 1.5}}));
        assert_eq!(policy.max_cost_per_agent, Some(1.5));

        // A non-positive ceiling (misconfiguration) must not clamp to zero.
        let open = TeamsConfig {
            max_total_budget_usd: 0.0,
            ..config.clone()
        };
        let policy = build_team_policy(&open, &json!({"policy": {"max_cost_per_agent": 3.0}}));
        assert_eq!(policy.max_cost_per_agent, Some(3.0));
    }

    #[tokio::test]
    async fn test_drain_team_events_buffers_budget_progress_only() {
        let (tx, rx) = tokio::sync::broadcast::channel(8);
        let buffer: Arc<std::sync::Mutex<Vec<(String, String)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let drainer = tokio::spawn(TeamTool::drain_team_events(rx, Arc::clone(&buffer)));

        tx.send(TeamEvent::AgentProgress {
            team_id: "team-x".to_string(),
            agent_id: "worker".to_string(),
            status: "Token budget warning: 50% used (25000/50000 tokens)".to_string(),
            current_tool: None,
            turns: 2,
        })
        .unwrap();
        // Lifecycle events are not budget telemetry; the drainer ignores them.
        tx.send(TeamEvent::WaveStarted {
            team_id: "team-x".to_string(),
            wave_index: 0,
            agent_ids: vec!["worker".to_string()],
        })
        .unwrap();
        drop(tx);
        drainer.await.unwrap();

        let buf = buffer.lock().unwrap();
        assert_eq!(buf.len(), 1);
        assert_eq!(buf[0].0, "worker");
        assert!(buf[0].1.contains("50%"));
    }

    #[tokio::test]
    async fn test_catalog_store_for_target_roots_at_target_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let daemon_ws = temp.path().join("daemon-ws");
        let target = temp.path().join("target-ws");
        tokio::fs::create_dir_all(daemon_ws.join(".baoclaw"))
            .await
            .unwrap();

        let cat_file = daemon_ws.join(".baoclaw").join("catalog.jsonl");
        let store = Arc::new(
            crate::engine::catalog::CatalogStore::open(&cat_file)
                .await
                .unwrap(),
        );

        let client = make_api_client();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.catalog = Some(store);
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);

        // Same workspace: keep the dispatching store.
        assert!(tool.catalog_store_for_target(&daemon_ws).await.is_none());

        // Different workspace: a writable store rooted at the target's .baoclaw.
        let target_store = tool.catalog_store_for_target(&target).await.unwrap();
        assert!(!target_store.is_read_only());
        match target_store.backend() {
            crate::engine::catalog::store::StoreBackend::File { events_db_path, .. } => {
                assert_eq!(
                    events_db_path,
                    &target.join(".baoclaw").join("catalog-events.db")
                );
            }
            _ => panic!("expected file-backed target store"),
        }

        // Entries written through the dispatch store persist in the target
        // workspace, not the dispatching one.
        let content = b"# Target Deliverable";
        let entry = crate::engine::catalog::IndexEntry {
            urn: "urn:baoclaw:artifact:target-ws:doc".into(),
            category: crate::engine::catalog::IndexCategory::Artifact,
            name: "doc".into(),
            relative_path: std::path::PathBuf::from("docs/doc.md"),
            content_hash: crate::engine::catalog::IndexEntry::compute_sha256(content),
            size_bytes: content.len() as u64,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: crate::engine::catalog::Provenance::default(),
            metadata: serde_json::json!({}),
        };
        target_store.insert(entry).await.unwrap();
        drop(target_store);

        let reopened = crate::engine::catalog::CatalogStore::open(
            &target.join(".baoclaw").join("catalog-events.db"),
        )
        .await
        .unwrap();
        assert!(reopened
            .get("urn:baoclaw:artifact:target-ws:doc")
            .await
            .is_some());
    }

    /// Regression: a registered target takes its registry slug (what
    /// `find_project_by_slug` matches) even when addressed through a
    /// different path spelling, so deliverable URNs minted during the
    /// dispatch resolve back to this store from any workspace. Path
    /// identity itself must be canonical, not textual, or symlinked
    /// workspaces would dispatch with the wrong slug — or open a second
    /// store on the daemon's own database.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_catalog_store_for_target_uses_registry_slug_identity() {
        let temp = tempfile::tempdir().unwrap();
        let daemon_ws = temp.path().join("daemon-ws");
        let target_real = temp.path().join("target-real");
        let target_link = temp.path().join("target-link");
        tokio::fs::create_dir_all(daemon_ws.join(".baoclaw"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(&target_real).await.unwrap();
        std::os::unix::fs::symlink(&target_real, &target_link).unwrap();

        let cat_file = daemon_ws.join(".baoclaw").join("catalog.jsonl");
        let store = Arc::new(
            crate::engine::catalog::CatalogStore::open(&cat_file)
                .await
                .unwrap(),
        );

        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            temp.path().join("projects.json"),
        ));
        reg.register(
            target_link.to_string_lossy().to_string(),
            "Target".to_string(),
        )
        .await
        .unwrap();

        let client = make_api_client();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.catalog = Some(store);
        kit.project_registry = Some(Arc::clone(&reg));
        let tool = TeamTool::new_with_full_tools(client, vec![], kit);

        // Same workspace addressed through an aliased path still resolves to
        // the dispatching store (no second store on the same database).
        let daemon_link = temp.path().join("daemon-link");
        std::os::unix::fs::symlink(&daemon_ws, &daemon_link).unwrap();
        assert!(tool.catalog_store_for_target(&daemon_link).await.is_none());

        let target_store = tool.catalog_store_for_target(&target_real).await.unwrap();
        assert_eq!(
            target_store.project_slug().await.as_deref(),
            Some("target-link"),
            "slug must come from the registry entry, not cwd detection"
        );
    }

    #[tokio::test]
    async fn test_team_tool_if_stale_checks_target_project_store() {
        let temp = tempfile::tempdir().unwrap();
        let daemon_ws = temp.path().join("daemon-ws");
        let target = temp.path().join("target-app");
        tokio::fs::create_dir_all(daemon_ws.join(".baoclaw"))
            .await
            .unwrap();

        // Dispatching workspace store stays empty: the fresh deliverable
        // lives only in the target project's store.
        let cat_file = daemon_ws.join(".baoclaw").join("catalog.jsonl");
        let daemon_store = Arc::new(
            crate::engine::catalog::CatalogStore::open(&cat_file)
                .await
                .unwrap(),
        );

        let report_path = target.join("docs").join("report.md");
        tokio::fs::create_dir_all(report_path.parent().unwrap())
            .await
            .unwrap();
        let content = b"# Security Report";
        tokio::fs::write(&report_path, content).await.unwrap();

        let target_cat = target.join(".baoclaw").join("catalog.jsonl");
        let target_store = crate::engine::catalog::CatalogStore::open(&target_cat)
            .await
            .unwrap();
        target_store
            .insert(crate::engine::catalog::IndexEntry {
                urn: "urn:baoclaw:artifact:target-app:report".into(),
                category: crate::engine::catalog::IndexCategory::Artifact,
                name: "report.md".into(),
                relative_path: std::path::PathBuf::from("docs/report.md"),
                content_hash: crate::engine::catalog::IndexEntry::compute_sha256(content),
                size_bytes: content.len() as u64,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: crate::engine::catalog::Provenance {
                    project_slug: "target-app".into(),
                    ..Default::default()
                },
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        drop(target_store);

        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            temp.path().join("projects.json"),
        ));
        reg.register(
            target.to_string_lossy().to_string(),
            "Target App".to_string(),
        )
        .await
        .unwrap();

        let client = make_api_client();
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.catalog = Some(daemon_store);
        kit.project_registry = Some(Arc::clone(&reg));

        let tool = TeamTool::new_with_full_tools(client, vec![], kit);
        let mut ctx = make_context();
        ctx.cwd = daemon_ws;

        let input = serde_json::json!({
            "task": "Security audit",
            "project": "target-app",
            "if_stale": true,
            "agents": [
                {
                    "id": "auditor",
                    "prompt": "Run audit",
                    "output_file": "docs/report.md"
                }
            ]
        });

        struct NoopProgress;
        #[async_trait::async_trait]
        impl ProgressSender for NoopProgress {
            async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
        }

        let dummy_progress = NoopProgress;
        let res = tool.call(input, &ctx, &dummy_progress).await.unwrap();
        assert_eq!(
            res.data.get("status").and_then(|v| v.as_str()),
            Some("skipped"),
            "freshness gate must consult the target project's store"
        );
        let deliverables = res
            .data
            .get("deliverables")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(deliverables.len(), 1);
        assert_eq!(deliverables[0].as_str(), Some("docs/report.md"));
    }
}
