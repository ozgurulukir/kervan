//! Minimal hermetic [`SharedState`] fixture for handler-level IPC tests:
//! every filesystem path is anchored under `dir`, and no live daemon or
//! `~/.kervan` state is touched.
use super::*;

pub(crate) async fn shared_state_for_test(
    dir: &Path,
    kervan_config: KervanConfig,
    mesh: Option<Arc<kervan_core::mesh::MeshStack>>,
) -> SharedState {
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let mut headless_kit = engine::kit::HeadlessEngineKit::for_test();
    let memory_store = Arc::new(engine::memory::MemoryStore::no_root());
    let memory_stores = Arc::new(engine::memory::MemoryStoreRegistry::new(Arc::clone(
        &memory_store,
    )));
    let memory_archive = Arc::new(engine::memory::MemoryArchive::load_with_path(
        dir.join("memory_archive.jsonl"),
    ));
    let memory_cleanup = Arc::new(engine::memory::MemoryCleanupScheduler::new(
        Arc::clone(&memory_store),
        Arc::clone(&memory_archive),
        kervan_config.memory.clone(),
    ));
    let state_manager = Arc::new(StateManager::new(CoreState {
        session_id: "test-session".to_string(),
        model: kervan_config.model.clone(),
        verbose: false,
        tasks: std::collections::HashMap::new(),
        usage: EMPTY_USAGE,
        total_cost_usd: 0.0,
    }));
    let mcp_manager =
        kervan_core::mcp::ConnectionManager::start_all(Vec::new(), Default::default(), None).await;
    let team_executor = Arc::new(engine::team::TeamManager::new());
    let project_registry = Arc::new(engine::projects::ProjectRegistry::new_with_path(
        dir.join("projects.json"),
    ));
    project_registry.set_team_manager(Arc::clone(&team_executor));
    headless_kit.project_registry = Some(Arc::clone(&project_registry));
    SharedState {
        tool_registry: tools::registry::ToolRegistry::new(Vec::new()),
        api_client: Arc::clone(&api_client),
        permission_gate: PermissionGate::new(),
        permission_manager: Arc::new(tokio::sync::RwLock::new(
            permissions::manager::PermissionManager::new(Default::default()),
        )),
        granted_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
        granted_write_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
        tool_health: engine::tool_health::ToolHealthHandle::default(),
        task_manager: Arc::new(TaskManager::new(
            api_client,
            Vec::new(),
            headless_kit.clone(),
        )),
        state_manager,
        kervan_config: Arc::new(std::sync::RwLock::new(kervan_config)),
        cli_thinking_config: ThinkingConfig::Disabled,
        _cli_resume_session_id: None,
        should_exit: Arc::new(AtomicBool::new(false)),
        shutdown_done: Arc::new(tokio::sync::OnceCell::new()),
        session_registry: Arc::new(engine::shared_session::SessionRegistry::new()),
        started_at: std::time::Instant::now(),
        crash_report: engine::crash_report::CrashReport::default(),
        skill_prompt: Arc::new(std::sync::RwLock::new(None)),
        skill_trust_cell: tools::builtins::SkillTrustCell::default(),
        skill_script_dirs: tools::builtins::SkillScriptDirs::default(),
        workspace_cwd: dir.to_string_lossy().into_owned(),
        config_path: dir.join("config.json"),
        memory_stores,
        client_tasks: crate::ClientTaskTracker::default(),
        pre_handshake_reload_limiter: crate::PreHandshakeReloadLimiter::new(),
        telemetry: None,
        model_budget: Arc::new(std::sync::Mutex::new(
            engine::model_router::budget::BudgetManager::load_from(dir.join("budget.json")),
        )),
        memory_archive,
        memory_cleanup,
        evolution_engine: Arc::new(engine::evolution::EvolutionEngine::new(dir)),
        cron_manager: Arc::new(engine::cron::CronManager::new_with_path(
            dir.join("cron.json"),
        )),
        wake_manager: Arc::new(engine::wake::WakeManager::new_with_path(
            dir.join("wake.json"),
        )),
        project_registry,
        cwd_exists: kervan_core::utils::fs::CwdExistsCache::new(),
        remote_fingerprints: kervan_core::utils::git_remote_cache::GitRemoteCache::new(|_| None),
        file_cache: Arc::new(tokio::sync::Mutex::new(
            engine::file_cache::FileCache::default_capacity(),
        )),
        tool_result_store: None,
        headless_kit,
        team_executor,
        mcp_manager,
        fleet_event_bus: Arc::new(kervan_core::engine::catalog::FleetEventBus::new(16)),
        mesh,
    }
}
