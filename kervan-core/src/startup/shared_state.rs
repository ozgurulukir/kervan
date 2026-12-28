// SharedState assembly (split from startup.rs).
use super::*;

/// Assemble the daemon [`SharedState`]: state manager, permission
/// gate/manager, task manager, team executor, memory archive/cleanup, and all
/// shared engine resources.
pub(crate) async fn assemble_shared_state(
    is_daemon: bool,
    kervan_config: KervanConfig,
    api_client: Arc<UnifiedClient>,
    tool_registry: tools::registry::ToolRegistryHandle,
    permission_gate: PermissionGate,
    permission_manager: Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    granted_search_dirs: permissions::GrantedSearchDirs,
    granted_write_dirs: permissions::GrantedWriteDirs,
    tool_health: engine::tool_health::ToolHealthHandle,
    evolution_engine: Arc<engine::evolution::EvolutionEngine>,
    memory_store: Arc<engine::memory::MemoryStore>,
    // #571: the same per-project registry the live tool registry resolves
    // memory through, so cleanup and the tools share one store map.
    memory_stores: Arc<engine::memory::MemoryStoreRegistry>,
    combined_append_prompt: Option<String>,
    // #329: the shared trust cell the live SkillTool reads, and the workspace
    // cwd the reseed path re-runs gated skill discovery against.
    skill_trust_cell: tools::builtins::SkillTrustCell,
    // #334: the shared activated-skill-directory cell. Stored on `SharedState`
    // so per-connection engines can stamp it onto their permission bridges
    // and team kits inherit it from the headless kit.
    skill_script_dirs: tools::builtins::SkillScriptDirs,
    workspace_cwd: String,
    config_path: PathBuf,
    telemetry: Option<Arc<engine::telemetry::collector::TelemetryCollector>>,
    file_cache: Arc<tokio::sync::Mutex<engine::file_cache::FileCache>>,
    tool_result_store: Option<Arc<engine::tool_result_store::ToolResultStore>>,
    mut headless_kit: engine::kit::HeadlessEngineKit,
    task_manager: Arc<TaskManager>,
    cli_thinking_config: ThinkingConfig,
    cli_resume_session_id: Option<String>,
    session_id: String,
    mcp_manager: Arc<kervan_core::mcp::ConnectionManager>,
    fleet_event_bus: Arc<kervan_core::engine::catalog::FleetEventBus>,
    mesh: Option<Arc<kervan_core::mesh::MeshStack>>,
) -> (SharedState, Arc<AtomicBool>) {
    let state_manager = Arc::new(StateManager::new(CoreState {
        session_id: session_id.clone(),
        model: kervan_config.model.clone(),
        verbose: false,
        tasks: std::collections::HashMap::new(),
        usage: EMPTY_USAGE,
        total_cost_usd: 0.0,
    }));

    // Detach daemon from controlling terminal and ignore SIGHUP.
    if is_daemon {
        #[cfg(unix)]
        unsafe {
            // #573: report EPERM if already group leader.
            if libc::setsid() == -1 {
                let err = std::io::Error::last_os_error();
                kervan_core::log_lifecycle!(
                    warn,
                    "[daemon] setsid() failed: {err}; daemon may retain its controlling terminal"
                );
            }
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
        }
    }

    let should_exit = Arc::new(AtomicBool::new(false));

    // Build the registry after permission_manager so teams.tool_permissions flows through.

    // Seed both allow-lists from the same home resolver the rest of the daemon
    // uses (#572). An empty environment resolves to None and seeds nothing —
    // never a /tmp fallback that any local process could pre-create.
    let granted_dirs = Arc::clone(&granted_search_dirs);
    {
        let (additional_search, additional_write, allow_temp) =
            if let Ok(ctx) = permission_manager.try_read() {
                let c = ctx.get_context();
                (
                    c.additional_search_dirs.clone(),
                    c.additional_write_dirs.clone(),
                    c.allow_temp_scratch_writes,
                )
            } else {
                // Unreadable manager: grant nothing extra, knob included
                // (fail closed matches the doc: false restores the old
                // boundary exactly). Log it — a contended manager at
                // startup must not silently disable the default-on knob.
                kervan_core::log_lifecycle!(
                    warn,
                    "[permissions] permission manager unreadable at startup: \
                     seeding no extra write dirs and disabling the temp \
                     scratch grant (fail closed); restart to re-seed"
                );
                (Vec::new(), Vec::new(), false)
            };
        seed_granted_dirs_in(
            kervan_core::brand::home_opt(),
            std::env::temp_dir().as_path(),
            allow_temp,
            &granted_dirs,
            &granted_write_dirs,
            &additional_search,
            &additional_write,
        );
    }

    // Kit assembly: the headless bundle is built by the caller (main) so
    // AgentTool can already carry it; here it just flows into SharedState.

    // Team state store — execution builds a fresh TeamExecutor per RPC from
    // the daemon's shared resources.
    let team_executor = Arc::new(engine::team::TeamManager::new());
    // #788 B / #1439: one registry shared with ProjectTool and the IPC surface,
    // always carrying the team manager so `remove` can never skip its guard on
    // a fallback registry.
    let project_registry = headless_kit
        .project_registry
        .clone()
        .unwrap_or_else(|| Arc::new(engine::projects::ProjectRegistry::new()));
    project_registry.set_team_manager(Arc::clone(&team_executor));
    headless_kit.project_registry = Some(Arc::clone(&project_registry));

    // Create memory archive and cleanup scheduler for periodic memory maintenance
    let memory_decay_config = kervan_config.memory.clone();
    let memory_archive = Arc::new(engine::memory::MemoryArchive::load_with_config(
        &memory_decay_config,
    ));
    let session_registry = Arc::new(engine::shared_session::SessionRegistry::new());
    let proposal_runner = Arc::new(engine::memory::cleanup::ProposalRunner::new(
        Arc::new(engine::evolution::distill::UnifiedExperienceModel::new(
            Arc::clone(&api_client),
        )),
        engine::evolution::distill::select_cheap_model(
            &kervan_config.model,
            &kervan_config.fallback_models,
        ),
        kervan_config.network.api_timeout_secs,
        Arc::new(engine::memory::SessionRegistryIdleGate::new(Arc::clone(
            &session_registry,
        ))),
    ));
    let memory_cleanup = Arc::new(
        engine::memory::MemoryCleanupScheduler::new(
            Arc::clone(&memory_store),
            Arc::clone(&memory_archive),
            memory_decay_config,
        )
        .with_stores(Arc::clone(&memory_stores))
        .with_proposal_runner(proposal_runner),
    );

    let shared = SharedState {
        tool_registry,
        api_client,
        permission_gate,
        permission_manager,
        granted_dirs,
        granted_write_dirs,
        tool_health,
        task_manager,
        state_manager,
        kervan_config: Arc::new(std::sync::RwLock::new(kervan_config)),
        cli_thinking_config,
        _cli_resume_session_id: cli_resume_session_id,
        should_exit: Arc::clone(&should_exit),
        shutdown_done: Arc::new(tokio::sync::OnceCell::new()),
        session_registry,
        started_at: std::time::Instant::now(),
        // Sampled once: the crash directory describes *previous* runs, and a
        // second scan would see the same files (#807). Off the async worker:
        // the scan does directory I/O even though it is bounded.
        crash_report: tokio::task::spawn_blocking(engine::crash_report::scan)
            .await
            .unwrap_or_default(),
        // #329: behind a lock so `reseed_skill_catalog` can swap the catalog
        // prompt in place after a config reload / trust mutation.
        skill_prompt: Arc::new(std::sync::RwLock::new(combined_append_prompt)),
        skill_trust_cell,
        skill_script_dirs,
        workspace_cwd,
        config_path,
        memory_stores,
        client_tasks: crate::ClientTaskTracker::default(),
        pre_handshake_reload_limiter: crate::PreHandshakeReloadLimiter::new(),
        telemetry,
        model_budget: Arc::new(std::sync::Mutex::new(
            engine::model_router::budget::BudgetManager::load(),
        )),
        memory_archive,
        memory_cleanup,
        evolution_engine,
        cron_manager: headless_kit
            .cron
            .clone()
            .unwrap_or_else(|| Arc::new(engine::cron::CronManager::new())),
        wake_manager: headless_kit
            .wake
            .clone()
            .unwrap_or_else(|| Arc::new(engine::wake::WakeManager::new())),
        project_registry,
        cwd_exists: kervan_core::utils::fs::CwdExistsCache::new(),
        remote_fingerprints: kervan_core::utils::git_remote_cache::GitRemoteCache::new(|p| {
            kervan_core::engine::trust::detect_git_remote(std::path::Path::new(p))
        }),
        file_cache,
        tool_result_store,
        headless_kit: {
            let kit = headless_kit;
            // Late-bind backstop: only fill slots the kit doesn't
            // already carry (main binds first; this covers assembly
            // paths that reach here without that bind).
            kit.mesh.bind_stack_if_empty(mesh.clone());
            kit
        },
        team_executor,
        mcp_manager,
        fleet_event_bus,
        mesh,
    };

    let stall_secs = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .turn_stall_threshold_secs;
    shared.session_registry.set_stall_threshold_secs(stall_secs);
    (shared, should_exit)
}
