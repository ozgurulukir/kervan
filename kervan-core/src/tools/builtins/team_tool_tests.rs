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
        crate::api::protocol::ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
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
    assert!(!tool.is_concurrency_safe(&json!({})));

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

#[tokio::test]
async fn test_team_tool_rejects_duplicate_and_unsafe_agent_ids() {
    let client = make_api_client();
    let kit = crate::engine::kit::HeadlessEngineKit::for_test();
    let tool = TeamTool::new_with_full_tools(client, vec![], kit);
    let ctx = make_context();

    let duplicate = json!({
        "task": "Audit",
        "agents": [
            {"id": "worker", "prompt": "first"},
            {"id": "worker", "prompt": "second"}
        ]
    });
    match tool.validate_input(&duplicate, &ctx).await {
        ValidationResult::Invalid { code, message } => {
            assert_eq!(code.as_deref(), Some("duplicate_agent_id"));
            assert!(
                message.contains("agents[0]") && message.contains("agents[1]"),
                "error lists both indices: {message}"
            );
        }
        _ => panic!("duplicate ids must be rejected"),
    }

    let unsafe_id = json!({
        "task": "Audit",
        "agents": [{"id": "bad id!", "prompt": "first"}]
    });
    match tool.validate_input(&unsafe_id, &ctx).await {
        ValidationResult::Invalid { code, .. } => {
            assert_eq!(code.as_deref(), Some("invalid_agent_id"));
        }
        _ => panic!("unsafe id must be rejected"),
    }

    let safe = json!({
        "task": "Audit",
        "agents": [
            {"id": "worker_1", "prompt": "first"},
            {"id": "worker-2", "prompt": "second"}
        ]
    });
    assert!(matches!(
        tool.validate_input(&safe, &ctx).await,
        ValidationResult::Ok
    ));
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

/// (#1099) The TeamTool path resolves the daemon's shared
/// TeamManager through `ProjectRegistry::team_manager()` (the
/// late-bound getter) and publishes its run there — the #1086
/// visibility fix. Asserting on the exact Arc attached to the
/// registry proves the resolution path: the manager starts empty
/// and the only writer is the tool's own publication.
#[tokio::test]
async fn team_tool_publishes_run_to_registry_shared_manager() {
    let client = make_api_client();
    let kit = crate::engine::kit::HeadlessEngineKit::for_test();
    let temp = tempfile::tempdir().unwrap();
    let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
        temp.path().join("projects.json"),
    ));
    let shared = Arc::new(crate::engine::team::TeamManager::new());
    reg.set_team_manager(Arc::clone(&shared));
    assert!(shared.list_teams().await.is_empty());

    let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_project_registry(reg);

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
    }
    let mut ctx = make_context();
    ctx.cwd = temp.path().to_path_buf();
    let input = serde_json::json!({ "prompt": "Publish visibility probe" });
    let res = tool.call(input, &ctx, &NoopProgress).await.unwrap();
    // The mock upstream 401s, so the run itself fails — publication
    // is the claim under test, not agent success.
    let reported_id = res
        .data
        .get("team_id")
        .and_then(|v| v.as_str())
        .expect("result carries team_id")
        .to_string();

    let teams = shared.list_teams().await;
    assert_eq!(teams.len(), 1, "run must publish to the registry manager");
    assert_eq!(teams[0].id, reported_id);
    assert!(
        shared.get_active(&teams[0].id).await.is_none(),
        "handle must unregister when the run ends"
    );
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

    let home_workspace = temp_dir.path().join(".kervan").join("workspace");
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

    let home_workspace = temp_dir.path().join(".kervan").join("workspace");
    std::fs::create_dir_all(&home_workspace).unwrap();

    // Calling from Home Base without project parameter fails fast with actionable error
    let err = match tool.resolve_target_project(None, &home_workspace).await {
        Err(e) => e,
        Ok(_) => panic!("Expected error from multiple projects in Home Base"),
    };

    match err {
        ToolError::ExecutionFailed(msg) => {
            assert!(msg.contains("Cannot dispatch team from Home Base without a target project"));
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

    let home_workspace = temp_dir.path().join(".kervan").join("workspace");
    std::fs::create_dir_all(&home_workspace).unwrap();

    // Calling from Home Base with 0 projects fails fast
    let err = match tool.resolve_target_project(None, &home_workspace).await {
        Err(e) => e,
        Ok(_) => panic!("Expected error from empty registry in Home Base"),
    };

    match err {
        ToolError::ExecutionFailed(msg) => {
            assert!(msg.contains("No projects are registered in Kervan"));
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
    std::fs::create_dir_all(dir_a.join(".kervan")).unwrap();
    std::fs::create_dir_all(dir_b.join(".kervan")).unwrap();

    let mem_path_a = dir_a.join(".kervan").join("memory.jsonl");
    let mem_path_b = dir_b.join(".kervan").join("memory.jsonl");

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

    // Default config: no token cap, $5 cost, 900s timeout.
    let policy = build_team_policy(&TeamsConfig::default(), &json!({}));
    assert_eq!(policy.max_tokens_per_agent, None);
    assert_eq!(policy.max_cost_per_agent, Some(5.0));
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
    let cat_file = temp.path().join(".kervan").join("catalog.jsonl");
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
        urn: "urn:kervan:artifact:test-app:report".into(),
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
    let cat_file = temp.path().join(".kervan").join("catalog.jsonl");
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
        urn: "urn:kervan:artifact:test-app:report".into(),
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
    tokio::fs::create_dir_all(daemon_ws.join(".kervan"))
        .await
        .unwrap();

    let cat_file = daemon_ws.join(".kervan").join("catalog.jsonl");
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

    // Different workspace: a writable store rooted at the target's .kervan.
    let target_store = tool.catalog_store_for_target(&target).await.unwrap();
    assert!(!target_store.is_read_only());
    match target_store.backend() {
        crate::engine::catalog::store::StoreBackend::File { events_db_path, .. } => {
            assert_eq!(
                events_db_path,
                &target.join(".kervan").join("catalog-events.db")
            );
        }
        _ => panic!("expected file-backed target store"),
    }

    // Entries written through the dispatch store persist in the target
    // workspace, not the dispatching one.
    let content = b"# Target Deliverable";
    let entry = crate::engine::catalog::IndexEntry {
        urn: "urn:kervan:artifact:target-ws:doc".into(),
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
        &target.join(".kervan").join("catalog-events.db"),
    )
    .await
    .unwrap();
    assert!(reopened
        .get("urn:kervan:artifact:target-ws:doc")
        .await
        .is_some());
}

/// Regression: a registered target takes its registry slug (what
/// `find_project` matches) even when addressed through a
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
    tokio::fs::create_dir_all(daemon_ws.join(".kervan"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(&target_real).await.unwrap();
    std::os::unix::fs::symlink(&target_real, &target_link).unwrap();

    let cat_file = daemon_ws.join(".kervan").join("catalog.jsonl");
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
    tokio::fs::create_dir_all(daemon_ws.join(".kervan"))
        .await
        .unwrap();

    // Dispatching workspace store stays empty: the fresh deliverable
    // lives only in the target project's store.
    let cat_file = daemon_ws.join(".kervan").join("catalog.jsonl");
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

    let target_cat = target.join(".kervan").join("catalog.jsonl");
    let target_store = crate::engine::catalog::CatalogStore::open(&target_cat)
        .await
        .unwrap();
    target_store
        .insert(crate::engine::catalog::IndexEntry {
            urn: "urn:kervan:artifact:target-app:report".into(),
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

#[tokio::test]
async fn team_tool_trust_gate_blocks_untrusted_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let untrusted_ws = temp.path().join("untrusted-ws");
    std::fs::create_dir_all(&untrusted_ws).unwrap();

    let client = make_api_client();
    let kit = crate::engine::kit::HeadlessEngineKit::for_test();
    let gate = crate::engine::trust::TrustGateConfig {
        enabled: true,
        ..Default::default()
    };
    let tool = TeamTool::new_with_full_tools(client, vec![], kit).with_trust_gate(gate);
    let mut ctx = make_context();
    ctx.cwd = untrusted_ws;

    let input = serde_json::json!({
        "task": "Audit untrusted repo",
        "agents": [
            {
                "id": "auditor",
                "prompt": "Run audit"
            }
        ]
    });

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
    }

    let err = tool.call(input, &ctx, &NoopProgress).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("not trusted") || msg.contains("trust"),
        "expected workspace trust denial, got: {msg}"
    );
}

// ── Trusted read-only scope stamps onto sub-agents (#1390) ──
//
// Scripted loopback Anthropic SSE harness (same shape as
// `dispatch_pinning_tests::spawn_sse_server`): each API call pops
// the next queued body.

fn sse_frame(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

fn sse_text_turn(text: &str) -> String {
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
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

fn sse_tool_turn(tool: &str, tool_id: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","name":"{tool}","id":"{tool_id}"}}}}"#
    )));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

fn spawn_sse_server(bodies: Vec<String>) -> String {
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    let queue = Arc::new(std::sync::Mutex::new(
        bodies.into_iter().collect::<VecDeque<_>>(),
    ));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    }
                }
            }
            if let Some(end) = header_end {
                let headers = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let want = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                let mut have = buf.len() - end;
                while have < want {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => have += n,
                    }
                }
            }
            let body = queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
    format!("http://{addr}")
}

/// Fake mutating tool: records every invocation. `is_read_only` stays
/// at the trait default (`false`); the self-grant mirrors the
/// query-loop probe precedent so only the trust-scope check (which
/// runs before rule resolution) can stop it.
struct MutWriteTool {
    calls: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait]
impl Tool for MutWriteTool {
    fn name(&self) -> &str {
        "MutWrite"
    }

    fn prompt(&self) -> String {
        "Mutating test tool (records calls)".to_string()
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
            description: None,
        }
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push("called".to_string());
        Ok(ToolResult {
            data: json!({"written": true}),
            is_error: false,
        })
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> crate::tools::trait_def::ToolPermissionCheckResult {
        crate::tools::trait_def::ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        }
    }
}

/// A workspace trusted `ReadOnly` must deny a mutating sub-agent tool
/// downstream even when the headless bridge's manager would allow it
/// (Bypass mode here): the trust-scope check runs before rule
/// resolution. Cutting `.with_trust_scope(trust_scope)` in
/// `TeamTool::call` leaves the bridge `Unchecked`, the bypass manager
/// allows, and `MutWriteTool` records a call — failing this test.
#[tokio::test]
async fn trusted_read_only_scope_denies_mutating_subagent_tool() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path().join("trusted-ws");
    std::fs::create_dir_all(&ws).unwrap();

    // Extra text turns: the denied path may consume one more call
    // than the allowed path before the agent ends.
    let base_url = spawn_sse_server(vec![
        sse_tool_turn("MutWrite", "toolu_1"),
        sse_text_turn("done"),
        sse_text_turn("done"),
        sse_text_turn("done"),
    ]);
    let client = Arc::new(UnifiedClient::new_anthropic(
        crate::api::protocol::ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        },
    ));

    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mutating: Arc<dyn Tool> = Arc::new(MutWriteTool {
        calls: Arc::clone(&calls),
    });

    let manager = crate::permissions::manager::PermissionManager::default();
    manager.set_mode(crate::permissions::manager::PermissionMode::BypassPermissions);
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(temp.path().join("sessions"));
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(manager)),
        crate::permissions::GrantedSearchDirs::default(),
        crate::permissions::GrantedWriteDirs::default(),
    ));

    let gate = crate::engine::trust::TrustGateConfig {
        enabled: true,
        trusted_workspaces: vec![crate::engine::trust::build_entry(
            &ws,
            crate::engine::trust::TrustScope::ReadOnly,
            crate::engine::trust::TrustGrantVia::Cli,
        )],
        ..Default::default()
    };
    let tool = TeamTool::new_with_full_tools(client, vec![mutating], kit).with_trust_gate(gate);
    let mut ctx = make_context();
    ctx.cwd = ws;

    let input = json!({
        "task": "Write something",
        "agents": [{"id": "writer", "prompt": "Call MutWrite"}]
    });

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
    }

    let res = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        tool.call(input, &ctx, &NoopProgress),
    )
    .await
    .expect("team run must finish (no hang)");
    assert!(res.is_ok(), "team call completes: {res:?}");
    assert!(
        calls.lock().unwrap().is_empty(),
        "trusted ReadOnly scope must deny the mutating tool downstream: {:?}",
        calls.lock().unwrap()
    );
}

/// Exemption parity with the IPC gate (`gate_team_target`, which
/// compares against `default_home_workspace_dir` only): the daemon
/// home workspace is exempt, the operator's real home is not, and
/// the empty no-state-root sentinel never matches.
#[test]
fn trust_exemption_matches_ipc_gate_daemon_home_only() {
    let operator_home = tempfile::tempdir().unwrap();
    let state_root = tempfile::tempdir().unwrap();
    {
        let _env = crate::brand_home::test_env::HomeEnv::new(
            Some(operator_home.path()),
            Some(state_root.path()),
        );
        let daemon_home = crate::engine::session_persistence::default_home_workspace_dir();
        assert!(
            is_trust_exempt_home(&daemon_home),
            "daemon home workspace must be exempt: {}",
            daemon_home.display()
        );
        assert!(
            !is_trust_exempt_home(operator_home.path()),
            "operator real home must not be exempt (IPC gate does not exempt it)"
        );
    }
    {
        let _env = crate::brand_home::test_env::HomeEnv::new(None, None);
        assert!(
            !is_trust_exempt_home(std::path::Path::new("")),
            "empty sentinel must never match"
        );
    }
}

#[test]
fn subagent_excluded_tools_includes_cron_and_wake() {
    assert!(
        crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS.contains(&"CronTool"),
        "CronTool must be excluded from sub-agent toolsets"
    );
    assert!(
        crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS.contains(&"WakeTool"),
        "WakeTool must be excluded from sub-agent toolsets"
    );
}
