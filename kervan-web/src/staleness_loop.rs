//! Periodic staleness watch loop (#1329).
//!
//! Runs on a dedicated OS thread instead of `tokio::task::spawn_blocking`:
//! dropping a Tokio runtime joins every blocking-pool task, so a walk wedged
//! on an unresponsive mount would stall SIGTERM exit past the drain cap. A
//! detached OS thread is abandoned when the process exits. Shutdown sets the
//! shared stop flag, which the bounded walks poll once per directory entry
//! (cooperative cancel), so a healthy walk ends promptly too.

use crate::identity::{StalenessWatch, STALENESS_INTERVAL};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Longest single sleep slice, so a stop request is seen within this bound
/// instead of waiting out the whole `STALENESS_INTERVAL`.
pub const STOP_CHECK_SLICE: Duration = Duration::from_millis(200);

/// Start the periodic staleness watch on a dedicated, detached OS thread.
/// The caller keeps the stop flag; the returned handle is not joined by
/// production code, which is exactly what keeps exit off the walk's critical
/// path.
pub fn spawn_staleness_watch(
    mut watch: StalenessWatch,
    stop: Arc<AtomicBool>,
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
    stop: Arc<AtomicBool>,
    interval: Duration,
    mut report: impl FnMut(String) + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("staleness-watch".to_string())
        .spawn(move || {
            while sleep_unless_stopped(interval, &stop) {
                if let Some(warning) = check(&stop) {
                    report(warning);
                }
            }
        })
}

/// Sleep up to `interval` in [`STOP_CHECK_SLICE`] steps; returns `false` as
/// soon as `stop` is set.
fn sleep_unless_stopped(interval: Duration, stop: &AtomicBool) -> bool {
    let mut slept = Duration::ZERO;
    while slept < interval {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let slice = STOP_CHECK_SLICE.min(interval - slept);
        std::thread::sleep(slice);
        slept += slice;
    }
    !stop.load(Ordering::Relaxed)
}

#[cfg(test)]
#[path = "staleness_loop_tests.rs"]
mod tests;
