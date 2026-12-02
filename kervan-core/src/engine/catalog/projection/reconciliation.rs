//! Periodic reconciliation sweep verifying in-memory projection verdicts against disk state.
//!
//! Randomly samples entries to detect out-of-band drift, logging warnings and triggering
//! Yellow rechecks if disparities are found.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use super::checker::FreshnessChecker;
use super::verdict::VerdictKind;
use super::FreshnessProjection;
use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::policy::{FreshnessPolicy, FreshnessStatus};

/// Runs a reconciliation sweep over given entries, reporting and self-healing any detected drift.
pub async fn run_reconciliation_sweep(
    projection: &FreshnessProjection,
    entries: &[IndexEntry],
    cwd: &Path,
    checker: &dyn FreshnessChecker,
    policy: &FreshnessPolicy,
) -> usize {
    let mut drift_count = 0;

    for entry in entries {
        let actual = checker.check_freshness(entry, cwd, policy).await;
        let recorded = projection.get_cached_verdict(&entry.urn).await;

        if let Some(rec) = recorded {
            let actual_fresh = matches!(actual, FreshnessStatus::Fresh);
            let is_drift = match rec.kind {
                VerdictKind::Green => !actual_fresh,
                VerdictKind::Red => actual_fresh,
                VerdictKind::Yellow => false,
            };

            if is_drift {
                drift_count += 1;
                projection.drift_detections.fetch_add(1, Ordering::SeqCst);
                crate::log_lifecycle!(
                    warn,
                    "[WARN] [freshness-drift] URN '{}': recorded {:?}, actual {:?}",
                    entry.urn,
                    rec.kind,
                    actual
                );
                projection.mark_needs_recheck(&entry.urn).await;
            }
        }
    }

    drift_count
}

/// Spawns a background task executing the periodic reconciliation sweep.
pub fn spawn_reconciliation_sweeper<F>(
    projection: Arc<FreshnessProjection>,
    entries_provider: F,
    cwd: std::path::PathBuf,
    checker: Arc<dyn FreshnessChecker>,
    policy: FreshnessPolicy,
    interval: Duration,
) -> tokio::task::JoinHandle<()>
where
    F: Fn() -> Vec<IndexEntry> + Send + Sync + 'static,
{
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        // The first tick fires immediately; skip it to wait for initial interval
        ticker.tick().await;

        loop {
            ticker.tick().await;
            let sample = entries_provider();
            let _ = run_reconciliation_sweep(&projection, &sample, &cwd, checker.as_ref(), &policy)
                .await;
        }
    })
}
