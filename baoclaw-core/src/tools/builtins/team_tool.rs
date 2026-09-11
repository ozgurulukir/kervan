use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

use crate::api::unified::UnifiedClient;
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
                            }
                        },
                        "required": ["id", "prompt"]
                    }
                },
                "count": {
                    "type": "integer",
                    "description": "For parallel mode without explicit agent definitions, number of parallel workers to spawn (default 1)."
                },
                "max_turns": {
                    "type": "integer",
                    "description": "Default maximum turns per sub-agent (default 10)."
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
         Sub-agents share a blackboard state (SharedState) for passing structured findings. \
         For simple single-agent tasks, supply 'prompt' to run an isolated sub-agent."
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

        let default_turns = input
            .get("max_turns")
            .and_then(|v| v.as_u64())
            .unwrap_or(self.config.default_turn_limit as u64) as u32;

        let model = context.model.clone();
        let cwd_path = PathBuf::from(&context.cwd);

        // Build TeamConfig
        let team_id = format!("team-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let mut team = AgentTeam::new(team_id.clone(), task.clone())
            .with_mode(mode)
            .with_cwd(context.cwd.to_string_lossy().to_string());

        let budget_usd = self
            .kit
            .max_budget_usd
            .unwrap_or(self.config.max_total_budget_usd);
        team.budget = Some(TeamBudget {
            max_cost_usd: Some(budget_usd),
            max_tokens: None,
            max_time_secs: Some(900),
        });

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

                if let Some(deps) = agent_val.get("dependencies").and_then(|v| v.as_array()) {
                    for dep in deps {
                        if let Some(dep_str) = dep.as_str() {
                            sub_agent = sub_agent.with_dependency(dep_str);
                        }
                    }
                }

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
                team.add_agent(single);
            } else {
                for i in 1..=count {
                    let id = format!("worker-{}", i);
                    let mut agent = SubAgent::new(&id, format!("{} (sub-task {})", task, i))
                        .with_name(format!("Worker {}", i));
                    agent
                        .metadata
                        .insert("role".to_string(), format!("Worker {}", i));
                    team.add_agent(agent);
                }
            }
        }

        // Anti-forkbomb guarantee: Sub-agents NEVER inherit TeamTool, AgentTool, or ToolSearchTool.
        // We pass tools to TeamExecutor using resolve_without:
        let subagent_tools =
            self.tools
                .resolve_without(&["TeamTool", "AgentTool", "ToolSearchTool"]);

        let policy = crate::engine::team::policy::TeamPolicy {
            max_turns_per_agent: default_turns,
            ..Default::default()
        };

        let executor = TeamExecutor::with_policy(
            Arc::clone(&self.api_client),
            subagent_tools,
            cwd_path,
            model,
            policy,
            self.kit.clone(),
        );

        // Execute team
        let result = executor.execute(team).await;

        // Format user-facing output
        let status_emoji = if result.success { "✅" } else { "❌" };
        let mut output = format!(
            "### {} Team Execution Result [{}]\n\n\
             - **Status:** {}\n\
             - **Mode:** {}\n\
             - **Duration:** {:.2}s\n\
             - **Total Tokens:** {}\n\
             - **Total Cost:** ${:.4}\n\n\
             #### Agent Outcomes:\n",
            status_emoji,
            result.team.id,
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
            output.push_str(&format!(
                "\n**{} [{}] ({})**\n",
                agent_icon, agent.id, agent.name
            ));
            if let Some(ref res) = agent.result {
                output.push_str(&format!("{}\n", res.trim()));
            } else if let Some(ref err) = agent.error {
                output.push_str(&format!("*Error:* {}\n", err));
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

        Ok(ToolResult {
            data: json!({
                "content": output,
                "team_id": result.team.id,
                "success": result.success,
                "duration_ms": result.duration_ms,
                "total_tokens": result.team.total_tokens,
                "total_cost_usd": result.team.total_cost_usd,
                "status": result.team.status.to_string(),
            }),
            is_error: !result.success,
        })
    }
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
}
