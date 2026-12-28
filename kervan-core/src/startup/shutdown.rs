// Graceful shutdown (split from startup.rs).
use super::*;

/// Graceful shutdown work shared by every daemon exit path (issue #419, #573):
/// stop accepting new work, wait for in-flight client tasks, flush every
/// in-process subsystem, persist sessions, then tear down MCP children.
/// Order matters — MCP teardown is last because `process::exit` paths skip
/// destructors, so the manager's kill_on_drop never fires on those routes.
pub(crate) async fn graceful_stop(shared: &SharedState) {
    // The SIGTERM/SIGINT handler and the main accept-loop exit can reach this
    // at the same time (`should_exit` makes the accept loop return, while the
    // signal task also calls it before `process::exit`). Run the flush exactly
    // once; whoever loses the race waits for the winner instead of racing a
    // second `persist_all` / MCP teardown over the same files.
    shared
        .shutdown_done
        .get_or_init(|| async { graceful_stop_once(shared).await })
        .await;
}

pub(crate) async fn graceful_stop_once(shared: &SharedState) {
    kervan_core::log_lifecycle!(
        info,
        "[daemon] graceful shutdown: draining and flushing subsystems..."
    );

    // Stop the memory-cleanup scheduler and let in-flight client turns finish
    // before we snapshot sessions, so no late write lands after persist_all.
    shared.memory_cleanup.shutdown().await;
    // Bounded so one stuck connection cannot hang shutdown forever; the
    // signal paths exit immediately afterwards regardless.
    if tokio::time::timeout(
        std::time::Duration::from_secs(CLIENT_DRAIN_TIMEOUT_SECS),
        shared.client_tasks.wait_all(),
    )
    .await
    .is_err()
    {
        kervan_core::log_lifecycle!(
            warn,
            "[daemon] client drain timed out; proceeding with shutdown"
        );
    }

    // Flush every subsystem whose state is buffered in memory or whose Drop
    // handler is skipped by `process::exit` (#573 finding 4).
    if let Some(ref telemetry) = shared.telemetry {
        telemetry.flush();
    }
    shared.cron_manager.flush().await;
    shared.wake_manager.flush().await;
    if let Err(error) = shared.project_registry.flush().await {
        kervan_core::log_lifecycle!(
            warn,
            error = %error,
            "[daemon] project registry flush failed during shutdown"
        );
    }
    // Await the debounced catalog exporter before the runtime drops: a
    // panicking worker would otherwise be swallowed by its detached
    // `JoinHandle` in dev builds and abort the process in release (#848).
    if let Some(catalog) = shared.headless_kit.catalog.as_ref() {
        if let Err(error) = catalog.shutdown_export().await {
            kervan_core::log_lifecycle!(
                warn,
                error = %error,
                "[daemon] catalog export worker failed during shutdown"
            );
        }
    }

    shared.session_registry.persist_all().await;
    // The mesh peer seq high-water marks are debounced in memory; flush the
    // pending ones before exit so a restart does not replay processed events.
    if let Some(bridge) = shared.mesh_bridge() {
        bridge.flush_peer_seqs().await;
    }
    shared.mcp_manager.shutdown_all().await;
    // Last: no further work may claim the state root after we release it.
    release_daemon_singleton();
    kervan_core::log_lifecycle!(info, "[daemon] graceful shutdown: complete");
}
