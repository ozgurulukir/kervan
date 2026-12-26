// Fixture engine startup (split from startup.rs).
use super::*;

/// 24D D1c-ii: load the fixture registry and install the global fixture
/// engine, then drive it from a 60s tick loop. No-op (with a log line) when
/// `fixtures.enabled` is false.
///
/// The registry load is blocking disk I/O on the async startup path, so it
/// runs on the blocking pool (the defect class #969 fixed elsewhere): a
/// runtime worker never stalls behind the directory walk. The registry is
/// still fully loaded before the fixture executor is built — the await sits
/// exactly where the synchronous load used to be.
pub(crate) async fn start_fixture_engine(shared: &SharedState) {
    // Snapshot the config fields this loader needs and drop the guard before
    // the blocking registry load: the read lock must never be held across
    // disk I/O, or config writers stall on the runtime (§3.D).
    let (
        fixtures_enabled,
        fixture_dir_opt,
        model,
        teams_budget,
        max_upstream_chars,
        telemetry_emit,
    ) = {
        let cfg = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        (
            cfg.fixtures.enabled,
            cfg.fixtures.dir.clone(),
            cfg.model.clone(),
            cfg.teams.max_total_budget_usd,
            cfg.teams.max_upstream_chars,
            cfg.teams.telemetry_emit,
        )
    };
    if !fixtures_enabled {
        kervan_core::log_lifecycle!(info, "[fixture] disabled");
        return;
    }
    let dir = fixture_dir_opt
        .map(std::path::PathBuf::from)
        .or_else(crate::engine::fixture::default_fixture_dir);
    let Some(dir) = dir else {
        kervan_core::log_lifecycle!(
            info,
            "[fixture] no state root (KERVAN_HOME / HOME) and no configured dir — \
             fixtures disabled, nothing loaded"
        );
        return;
    };
    let load_dir = dir.clone();
    let registry = match tokio::task::spawn_blocking(move || {
        crate::engine::fixture::FixtureRegistry::load(&load_dir)
    })
    .await
    {
        // A join error (blocking task panicked) and an io error degrade to
        // the same warning as the synchronous load did — fixtures stay an
        // optional loop, never a startup blocker.
        Ok(Ok(registry)) => registry,
        Ok(Err(_)) | Err(_) => {
            kervan_core::log_lifecycle!(warn, "[fixture] WARNING: registry load failed");
            return;
        }
    };
    let fixture_count = registry.all().len();
    // Sub-agent toolbelt: exclude orchestration, mutation, and out-of-team
    // session tools using the single canonical exclusion list.
    let subagent_tools = shared
        .tool_registry
        .snapshot_without(crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS);
    let executor = std::sync::Arc::new(
        crate::engine::team::TeamExecutor::new(
            std::sync::Arc::clone(&shared.api_client),
            subagent_tools,
            home_directory(),
            model,
            shared.headless_kit.clone(),
        )
        // Fixture teams reach the executor without a budget; the configured
        // default cost cap becomes their team-level backstop.
        .with_default_team_budget_usd(teams_budget)
        .with_max_upstream_chars(max_upstream_chars)
        // Wrapper teams opt out anyway; this keeps the knob honest here too.
        .with_telemetry_emit(telemetry_emit),
    );
    let dispatcher = std::sync::Arc::new(
        crate::engine::fixture_dispatch::TeamDispatcher::new(executor)
            // 24D deliverable 5: late-bound mesh handles so runs with an
            // output_contract.mailbox_to route into the agent mailbox at the
            // post-dispatch slot (fixture::router). Handles bind when the
            // mesh starts; until then output stays journal-only.
            .with_mesh(shared.headless_kit.mesh.clone()),
    );
    // 24D deliverable 4 (issue #162 item 3): the render context reads the
    // LIVE mailbox inbox digest at every fire (turn boundary) — late-bound
    // through the same handle set as the dispatcher, so a mesh leg that is
    // not bound yet (or mesh off) degrades to the empty form, never a
    // failed fire. See fixture::context for the resolution path and
    // fixture::digest for the clamp.
    let mesh = shared.headless_kit.mesh.clone();
    let context_fn =
        std::sync::Arc::new(move || crate::engine::fixture::turn_boundary_context(&mesh));
    let mut engine = crate::engine::fixture::FixtureEngine::new(registry, dispatcher, context_fn);
    // Run state lives NEXT to the fixtures being loaded (the registry ignores
    // dotfiles), not in a hardcoded default dir.
    engine = engine.with_state_path(dir.join(".state.json"));
    engine.set_enabled(true);
    if let Some(handle) = crate::engine::fixture::install_engine(engine) {
        kervan_core::log_lifecycle!(info, "[fixture] engine started ({fixture_count} fixtures)");
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                // A tick is fully synchronous and can hold the engine mutex
                // for a whole team run (minutes): shift it onto the blocking
                // pool so no runtime worker stalls behind it.
                let _ = tokio::task::spawn_blocking({
                    let handle = std::sync::Arc::clone(&handle);
                    move || {
                        if let Ok(mut e) = handle.lock() {
                            e.tick(chrono::Utc::now());
                        }
                    }
                })
                .await;
            }
        });
    }
}
