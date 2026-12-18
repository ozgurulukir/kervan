// Accept loop and backoff (split from startup.rs).
use super::*;

/// Exponential backoff for consecutive accept errors, capped so a degraded
/// daemon retries slowly instead of spinning on stderr (#573 finding 1).
pub(crate) fn accept_backoff_ms(consecutive_errors: u32) -> u64 {
    let shift = consecutive_errors.saturating_sub(1).min(20);
    ACCEPT_INITIAL_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(ACCEPT_MAX_BACKOFF_MS)
}

/// Main accept loop — spawns a task per client connection.
/// Multiple clients can be connected simultaneously, each
/// with its own independent QueryEngine / conversation history.
/// Only `shutdown` RPC terminates the daemon.
pub(crate) async fn run_accept_loop(
    server: &IpcServer,
    shared: &SharedState,
    should_exit: &Arc<AtomicBool>,
) {
    let should_exit_clone = Arc::clone(should_exit);
    // Bound simultaneous clients (#457 finding 4b). Every accepted connection
    // spawns broadcast, cron and wake subscribers, so an unbounded accept loop
    // is a resource-exhaustion path.
    let client_slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CLIENTS));
    let mut consecutive_errors: u32 = 0;
    loop {
        if should_exit.load(Ordering::Relaxed) {
            kervan_core::log_lifecycle!(info, "should_exit detected — breaking accept loop");
            break;
        }
        kervan_core::log_lifecycle!(info, "Waiting for client connection...");

        // Use select to race accept against a periodic should_exit check
        // so shutdown actually terminates the daemon promptly
        let accept_result = tokio::select! {
            result = server.accept() => Some(result),
            _ = async {
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(SHUTDOWN_CHECK_INTERVAL_MS))
                        .await;
                    if should_exit_clone.load(Ordering::Relaxed) {
                        break;
                    }
                }
            } => None,
        };

        match accept_result {
            None => {
                kervan_core::log_lifecycle!(
                    info,
                    "should_exit watcher fired — breaking accept loop"
                );
                break;
            }
            Some(Ok(mut conn)) => {
                consecutive_errors = 0;
                let permit = match Arc::clone(&client_slots).try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Refusing client: {} connections already active (limit {})",
                            MAX_CONCURRENT_CLIENTS,
                            MAX_CONCURRENT_CLIENTS
                        );
                        // #573 finding 5: tell the client the real cause instead
                        // of dropping the socket to a bare EOF.
                        let _ = conn
                            .send_error_with_data(
                                None,
                                JSONRPC_APP_ERROR,
                                "Daemon client limit reached".to_string(),
                                serde_json::json!({
                                    "error": "client_limit_reached",
                                    "limit": MAX_CONCURRENT_CLIENTS,
                                }),
                            )
                            .await;
                        drop(conn);
                        continue;
                    }
                };
                kervan_core::log_lifecycle!(
                    info,
                    cwd = %shared.workspace_cwd,
                    "Client connected"
                );
                let client_shared = shared.clone();
                let handle = tokio::spawn(async move {
                    // Held for the lifetime of the connection.
                    let _permit = permit;
                    crate::handle_client(conn, client_shared).await;
                });
                shared.client_tasks.track(handle);
            }
            Some(Err(e)) => {
                consecutive_errors += 1;
                kervan_core::log_lifecycle!(
                    warn,
                    "Accept error ({} consecutive): {}",
                    consecutive_errors,
                    e
                );
                if consecutive_errors >= ACCEPT_MAX_CONSECUTIVE_ERRORS {
                    kervan_core::log_lifecycle!(
                        error,
                        "Too many consecutive accept errors ({}); stopping daemon",
                        consecutive_errors
                    );
                    should_exit.store(true, Ordering::Relaxed);
                    break;
                }
                let backoff =
                    std::time::Duration::from_millis(accept_backoff_ms(consecutive_errors));
                tokio::time::sleep(backoff).await;
            }
        }
    }
}
