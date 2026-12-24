//! Periodic staleness watch loop (#1329).
//!
//! Runs on a dedicated OS thread instead of `tokio::task::spawn_blocking`:
//! dropping a Tokio runtime joins every blocking-pool task, so a walk wedged
//! on an unresponsive mount would stall SIGTERM exit past the drain cap. A
//! detached OS thread is abandoned when the process exits. Shutdown sets the
//! shared [`StopSignal`], which wakes the thread's interval wait immediately
//! and which the bounded walks poll once per directory entry (cooperative
//! cancel), so a healthy walk ends promptly too.

use crate::identity::{StalenessWatch, STALENESS_INTERVAL};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Shared stop flag + wakeup so shutdown interrupts the interval wait
/// instead of sleeping out the remaining 60 s, with one wakeup per interval
/// rather than a polling slice (#1329 review).
pub struct StopSignal {
    stopped: AtomicBool,
    lock: Mutex<()>,
    wake: Condvar,
}

impl Default for StopSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl StopSignal {
    pub fn new() -> Self {
        Self {
            stopped: AtomicBool::new(false),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    /// Request stop: set the flag, then wake any waiter. Idempotent.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.wake.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// The per-entry cancel flag for the bounded walks.
    pub fn flag(&self) -> &AtomicBool {
        &self.stopped
    }

    /// Wait up to `interval`, returning `false` as soon as stop is requested.
    fn wait_interval(&self, interval: Duration) -> bool {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_stopped() {
            return false;
        }
        let _ = self
            .wake
            .wait_timeout(guard, interval)
            .unwrap_or_else(|e| e.into_inner());
        !self.is_stopped()
    }
}

/// Start the periodic staleness watch on a dedicated, detached OS thread.
/// The caller keeps the stop signal; the returned handle is not joined by
/// production code, which is exactly what keeps exit off the walk's critical
/// path.
pub fn spawn_staleness_watch(
    mut watch: StalenessWatch,
    stop: Arc<StopSignal>,
) -> std::io::Result<JoinHandle<()>> {
    spawn_check_loop(
        move |cancel| watch.check_cancellable(cancel),
        stop,
        STALENESS_INTERVAL,
        |warning| tracing::warn!("{warning}"),
    )
}

/// Seam for tests: the same detached-thread loop with an injected check,
/// interval, and warning sink. `check` receives the stop flag so it can poll
/// it cooperatively; returning `None` just means "nothing to report".
pub(crate) fn spawn_check_loop(
    mut check: impl FnMut(&AtomicBool) -> Option<String> + Send + 'static,
    stop: Arc<StopSignal>,
    interval: Duration,
    mut report: impl FnMut(String) + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("staleness-watch".to_string())
        .spawn(move || {
            while stop.wait_interval(interval) {
                if let Some(warning) = check(stop.flag()) {
                    report(warning);
                }
            }
        })
}

/// Arm a shutdown receiver to stop the watch. Split out so the wiring is
/// unit-testable: a task spawned to do this raced with runtime drop, and
/// the flag was sometimes never set (#1329 review).
pub fn arm_stop_on_shutdown(
    mut shutdown: crate::shutdown::Shutdown,
    stop: Arc<StopSignal>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = shutdown.wait().await;
        stop.stop();
    })
}

#[cfg(test)]
#[path = "staleness_loop_tests.rs"]
mod tests;
