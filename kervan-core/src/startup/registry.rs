// Engine tool registry construction (split from startup.rs).
use super::*;

/// Build the daemon's live tool registry: builtin head, MCP buckets
/// published by the connection manager, and the pinned tail (AgentTool with
/// the registry view, ToolSearchTool last). Consumers snapshot per unit of
/// work, so later MCP catalog refreshes are observed without a restart.
///
/// Returns the registry, the task manager and the daemon's `SkillTrustCell`
/// (#329): the caller stores the cell on `SharedState` so `config reload` /
/// `trust add` / `trust revoke` can re-seed the Skill tool's gate snapshot
/// and the catalog prompt without a restart.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_engine_registry(
    cwd_str: &str,
    sandbox_config: &Option<Arc<engine::sandbox::SandboxConfig>>,
    api_client: &Arc<UnifiedClient>,
    evolution_engine: &Arc<engine::evolution::EvolutionEngine>,
    kit: &engine::kit::HeadlessEngineKit,
    memory_store: &Arc<engine::memory::MemoryStore>,
    memory_stores: &Arc<engine::memory::MemoryStoreRegistry>,
    mcp_manager: &Arc<kervan_core::mcp::ConnectionManager>,
    kervan_config: &crate::config::KervanConfig,
    granted_search_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    // #334: the daemon's ONE activated-skill-directory cell, shared with the
    // permission bridges so a successful activation widens the read-only
    // allowance live.
    skill_script_dirs: &tools::builtins::SkillScriptDirs,
) -> (
    tools::registry::ToolRegistryHandle,
    Arc<TaskManager>,
    tools::builtins::SkillTrustCell,
) {
    // The granted-dir allow-lists are created by the caller (main) BEFORE
    // this build: TeamTool clones the headless kit at construction, so the
    // kit's headless permission bridge must already carry the same Arcs the
    // tools below receive. Seeding happens after the permission context
    // loads (assemble_shared_state).

    // Build the core tool list (everything except AgentTool itself, which is added after)
    // BashTool is optionally sandboxed based on --sandbox CLI flag
    let bash_tool: BashTool = match &sandbox_config {
        Some(cfg) => BashTool::with_sandbox(Arc::clone(cfg)),
        None => BashTool::new(),
    };
    // #332: ONE gated discovery pass decides two things — whether the Skill
    // tool exists at all and, when it does, the exact `enum` of names its
    // `skill` parameter accepts (the same names the `__list__` catalog and
    // the system-prompt skill list show, because the gate snapshot below is
    // the one `load_prompts_and_memory` injects). Fail-closed is inherited:
    // gate-hidden project skills never appear in `discover_skills_gated`
    // output, so they cannot appear in the enum either.
    // #329: ONE shared cell for the live gate snapshot. The registry's Skill
    // tool takes a clone (so the tool observes re-seeds) and the daemon
    // retains a clone on `SharedState` (so the reload/trust handlers can
    // write it). Never two cells: a second one would drift.
    let skill_trust_cell = tools::builtins::trust_cell(Some(kervan_config.trust_gate.clone()));
    let skill_names = skill_names_for_registry(cwd_str, &kervan_config.trust_gate).await;
    let skill_tool =
        skill_tool_for_registry(cwd_str, &skill_names, &skill_trust_cell, skill_script_dirs);
    let mut core_tools: Vec<Arc<dyn tools::Tool>> = vec![
        Arc::new(bash_tool),
        Arc::new(FileReadTool::new(vec![]).with_granted_dirs(Arc::clone(granted_search_dirs))),
        Arc::new(FileWriteTool::new(vec![]).with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(FileEditTool::new(vec![]).with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(tools::builtins::GlobTool::with_granted_dirs(Arc::clone(
            granted_search_dirs,
        ))),
        Arc::new(tools::builtins::GrepTool::with_granted_dirs(Arc::clone(
            granted_search_dirs,
        ))),
        Arc::new(WebFetchTool::new()),
        Arc::new(WebSearchTool::with_config(Some(&kervan_config.search))),
        Arc::new(ImageGenTool::with_config(Some(kervan_config.image.clone()))),
        Arc::new(ImageEditTool::with_config(Some(
            kervan_config.image.clone(),
        ))),
        Arc::new(NotebookEditTool::new().with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(TodoWriteTool::new()),
        // Memory tools share the daemon's long-lived store instance so saves
        // and recalls are immediately visible to the prompt fragment, the
        // search tool and the IPC control plane. The registry makes each call
        // resolve the calling session's own store (#571) — without it a save
        // from one workspace would land in the global store the engine never
        // reads.
        Arc::new(
            MemoryTool::new(Arc::clone(memory_store))
                .with_store_registry(Arc::clone(memory_stores)),
        ),
        Arc::new(
            MemorySearchTool::new(Arc::clone(memory_store))
                .with_store_registry(Arc::clone(memory_stores)),
        ),
        // 24B: agent-facing mesh mailbox (send/inbox/reply) — late-bound via
        // MeshHandleSet so handle binding order never matters.
        Arc::new(tools::builtins::MailboxTool::new(kit.mesh.clone())),
    ];
    // #332: the Skill tool slot stays exactly where it was in the head list,
    // but it is only filled when discovery found something to activate — a
    // tool whose enum would be empty is dead weight in every request.
    if let Some(skill_tool) = skill_tool {
        core_tools.push(Arc::new(skill_tool));
    }
    core_tools.push(Arc::new(tools::builtins::EvolveTool::new(Arc::clone(
        evolution_engine,
    ))));
    if let Some(ref catalog) = kit.catalog {
        core_tools.push(Arc::new(tools::builtins::CatalogTool::new(Arc::clone(
            catalog,
        ))));
    }
    let project_reg = kit
        .project_registry
        .clone()
        .unwrap_or_else(|| Arc::new(engine::projects::ProjectRegistry::new()));
    core_tools.push(Arc::new(ProjectTool::new(project_reg.clone())));
    // The federated search scatter comes from the kit so UnifiedSearchTool,
    // the /find IPC path and the mesh router's Stream 0x08 leg all share one
    // scatter instance. None = mesh disabled and mesh searches fail loud.
    let mut unified_search = tools::builtins::UnifiedSearchTool::new(
        Arc::clone(memory_store),
        kit.catalog.clone(),
        Some(project_reg.clone()),
    )
    .with_store_registry(Arc::clone(memory_stores));
    if let Some(ref scatter) = kit.mesh_search_scatter {
        unified_search = unified_search.with_mesh_scatter(Arc::clone(scatter));
    }
    core_tools.push(Arc::new(unified_search));

    let cron_mgr = kit
        .cron
        .clone()
        .unwrap_or_else(|| Arc::new(engine::cron::CronManager::new()));
    core_tools.push(Arc::new(CronTool::new(cron_mgr)));
    let wake_mgr = kit
        .wake
        .clone()
        .unwrap_or_else(|| Arc::new(engine::wake::WakeManager::new()));
    core_tools.push(Arc::new(WakeTool::new(wake_mgr)));
    let registry = tools::registry::ToolRegistry::new(core_tools);

    // MCP buckets publish into the registry before the tail exists; the
    // tail tools hold the handle and see every later refresh.
    mcp_manager.attach_registry(registry.clone());
    let published = mcp_manager.boot_and_register().await;
    if published > 0 {
        kervan_core::log_lifecycle!(info, "MCP tools registered: {published}");
    }

    let task_manager = Arc::new(
        TaskManager::with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
            .with_wake(kit.wake.clone()),
    );

    // 24C: the telemetry emit knob (teams.telemetry_emit) flows into each
    // TeamExecutor at its construction site — TeamTool's with_teams_config,
    // the IPC team path reading shared.kervan_config, and the fixture executor
    // below — never as a process global (that would make lib tests
    // order-dependent).

    registry.install_tail(vec![
        Arc::new(
            TeamTool::new_with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
                .with_teams_config(kervan_config.teams.clone())
                .with_trust_gate_cell(Arc::clone(&skill_trust_cell)),
        ),
        Arc::new(TaskTool::new(Arc::clone(&task_manager))),
        Arc::new(ToolSearchTool::with_registry(registry.clone())),
    ]);
    kervan_core::log_lifecycle!(info, "Total tools registered: {}", registry.len());

    (registry, task_manager, skill_trust_cell)
}

/// The first-party companion skills the team rubric may point a model at
/// (#372): `(skill name, what to load it for)`.
///
/// Names live here, NOT baked into the rubric text: a skill that did not
/// resolve for the session must not be advertised (see
/// [`domain_skills_bullet`]). The list is fixed because the wording is
/// hand-written per skill; a resolved skill outside this list is simply not
/// name-dropped (it is still advertised by the `# Loaded Skills` catalog).
pub(crate) const DOMAIN_SKILL_HINTS: &[(&str, &str)] = &[
    ("team-orchestration", "for multi-stage DAGs"),
    ("team-worktrees", "for git worktree isolation"),
    (
        "catalog-lineage",
        "for deliverable freshness and W3C PROV staleness diagnosis",
    ),
    ("fleet-mesh", "for distributed multi-host fleet operations"),
    ("fix-loop", "for the shared loop budget + identity contract"),
    ("issue-fix-loop", "for running an issue queue end to end"),
    ("review-fix-loop", "for review rounds on an existing PR"),
];
