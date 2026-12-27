// Background task startup (split from startup.rs).
use super::*;

/// Start memory cleanup scheduler and install the graceful-shutdown signal
/// handlers (SIGTERM/SIGINT; Windows SCM monitor on Windows). Async because
/// it awaits the fixture engine startup, whose registry load runs on the
/// blocking pool (#979).
pub(crate) async fn start_background_tasks(shared: &SharedState, is_daemon: bool) {
    start_fixture_engine(shared).await;

    // Crash report (#807), session retention (#805), watchdog (#802), and signal dump (#806).
    engine::crash_report::report_previous_run(&shared.crash_report, is_daemon);
    if is_daemon {
        engine::sd_notify::notify_ready();
        engine::sd_notify::spawn_watchdog_task(Arc::clone(&shared.session_registry));
    }
    engine::task_dump::spawn_signal_task(Arc::clone(&shared.session_registry), shared.started_at);
    {
        let registry = Arc::clone(&shared.session_registry);
        let config = Arc::clone(&shared.kervan_config);
        engine::session_maintenance::spawn_pruner(registry, move || {
            let config = config.read().unwrap_or_else(|e| e.into_inner());
            engine::session_maintenance::PrunePolicy::from_config(&config)
        });
    }

    // Start memory cleanup scheduler (decay/archive + daily consolidation by default).
    {
        let memory_cleanup = Arc::clone(&shared.memory_cleanup);
        tokio::spawn(async move {
            let _ = memory_cleanup.start().await;
        });
    }

    // ══════════════════════════════════════════════════════════
    // P3-1c: Graceful shutdown handler (SIGTERM/SIGINT)
    // On shutdown signal, persist all sessions to disk before exiting.
    // ══════════════════════════════════════════════════════════
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            use tokio::signal;

            let ctrl_c = async {
                let _ = signal::ctrl_c().await;
            };

            #[cfg(unix)]
            let terminate = async {
                let mut sig = signal::unix::signal(signal::unix::SignalKind::terminate())
                    .expect("failed to install SIGTERM handler (init-time; no recovery possible)");
                sig.recv().await;
            };

            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();

            tokio::select! {
                _ = ctrl_c => {}
                _ = terminate => {}
            }

            kervan_core::log_lifecycle!(
                info,
                "[daemon] received shutdown signal, persisting sessions..."
            );
            // Stop the accept loop first so no new client is tracked while
            // graceful_stop drains in-flight tasks (#573 finding 4).
            shared.should_exit.store(true, Ordering::Relaxed);
            graceful_stop(&shared).await;
            kervan_core::log_lifecycle!(info, "[daemon] shutdown complete, exiting");
            std::process::exit(0);
        });
    }

    // ══════════════════════════════════════════════════════════
    // Windows service shutdown monitor (P3-1d)
    // When running as a child of the service host (--daemon mode),
    // periodically check if SCM has requested stop via the service host.
    // The service host sets the shutdown flag, and this monitor persists
    // sessions and exits gracefully.
    // ══════════════════════════════════════════════════════════
    #[cfg(target_os = "windows")]
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if crate::windows_service::is_shutdown_requested() {
                    kervan_core::log_lifecycle!(
                        info,
                        "[daemon] Windows SCM requested shutdown, persisting sessions..."
                    );
                    shared.should_exit.store(true, Ordering::Relaxed);
                    graceful_stop(&shared).await;
                    kervan_core::log_lifecycle!(info, "[daemon] shutdown complete, exiting");
                    std::process::exit(0);
                }
            }
        });
    }
}
