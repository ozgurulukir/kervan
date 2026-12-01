//! Bounded retention for the on-disk session registry (#805).
//!
//! The archiver could always move a stale row into `archive/`, but its only
//! entry point (`SessionRegistry::archive_stale`/`archive_stale_default`) had
//! no callers of its own, so the index grew forever and the `sessionsList` RPC
//! faithfully reported dead sessions. This module is that caller — one pass at
//! startup and then on a fixed cadence.
//!
//! Two invariants shape it:
//!
//! * **A live session is never archived.** Age is a heuristic about absence,
//!   and the daemon knows better: every pass takes the registry lifecycle lock,
//!   snapshots the sessions it holds in memory (idle, attached, or mid-turn),
//!   and hands that set to the archive walk, so those ids are exempt regardless
//!   of their timestamps — and no restore can slip in between the snapshot and
//!   the walk.
//! * **Maintenance is observable.** Each pass records how many rows it removed
//!   and when, so `sessionsList`/`health` can report it instead of the operator
//!   discovering the registry silently shrank.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tracing::{error, info, warn};

use super::session_persistence::{self, DEFAULT_ARCHIVE_AGE_DAYS};
use super::shared_session::SessionRegistry;
use crate::config::KervanConfig;

/// Cadence of the retention pass when `session_prune_interval_hours` is unset.
pub const DEFAULT_PRUNE_INTERVAL_HOURS: u64 = 6;

/// Upper bound on the retention window (10 years). Anything larger is a typo,
/// and it would overflow the archiver's `i64` day arithmetic.
pub const MAX_RETENTION_DAYS: u64 = 3_650;

/// Retention window and cadence, both from global config only.
///
/// `session_retention_days` and `session_prune_interval_hours` are absent from
/// `PROJECT_OVERRIDABLE_KEYS`, so a workspace config cannot shorten the window
/// over the daemon's own state root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunePolicy {
    /// Rows inactive for more than this many days leave the index.
    pub after_days: u64,
    /// Time between passes.
    pub interval: Duration,
}

impl Default for PrunePolicy {
    fn default() -> Self {
        Self {
            after_days: DEFAULT_ARCHIVE_AGE_DAYS,
            interval: Duration::from_secs(DEFAULT_PRUNE_INTERVAL_HOURS * 3600),
        }
    }
}

impl PrunePolicy {
    /// Read the policy from the merged config.
    pub fn from_config(config: &KervanConfig) -> Self {
        Self::new(
            config.session_retention_days,
            config.session_prune_interval_hours,
        )
    }

    /// Build a policy from raw config values. A zero in either slot is a
    /// misconfiguration, not an instruction: `0` days would archive every row
    /// with any age at all, and `0` intervals would spin. Both degrade to the
    /// documented default, and a window beyond [`MAX_RETENTION_DAYS`] is clamped
    /// down — an absurd `u64` would otherwise reach the archiver's date
    /// arithmetic as a negative duration and archive everything.
    pub fn new(after_days: u64, interval_hours: u64) -> Self {
        let default = Self::default();
        let after_days = if after_days == 0 {
            default.after_days
        } else {
            after_days.min(MAX_RETENTION_DAYS)
        };
        let interval_secs = if interval_hours == 0 {
            default.interval.as_secs()
        } else {
            interval_hours.saturating_mul(3600)
        };
        Self {
            after_days,
            interval: Duration::from_secs(interval_secs),
        }
    }
}

/// Run one retention pass and record its outcome.
///
/// Returns the session ids archived: index rows removed plus stale orphan
/// transcripts moved out of the sessions directory. A failed pass records an
/// empty batch and a warning, and still advances `last_prune_at` — it means
/// "last attempt", so `health` can tell "ran, archived nothing" from "never
/// ran" (`kervan sessions` only prints the counters once something was
/// archived).
pub async fn prune_once(registry: &SessionRegistry, policy: &PrunePolicy) -> Vec<String> {
    // Held across the walk: see `SessionRegistry::lifecycle_guard`.
    let _lifecycle = registry.lifecycle_guard().await;
    let keep: HashSet<String> = registry.live_session_ids().await;
    let sessions_dir = registry.persistence_dir().clone();
    let result =
        session_persistence::archive_stale_sessions_async(sessions_dir, policy.after_days, keep)
            .await;

    let pruned = match result {
        Ok(pruned) => pruned,
        Err(error) => {
            warn!("[session-maintenance] WARNING: retention pass failed: {error}");
            Vec::new()
        }
    };
    registry
        .record_prune(pruned.len(), Utc::now().to_rfc3339())
        .await;
    if !pruned.is_empty() {
        info!(
            count = pruned.len(),
            after_days = policy.after_days,
            "[session-maintenance] archived stale session rows"
        );
    }
    pruned
}

/// Spawn the retention loop: a pass immediately — a restart is exactly when the
/// index most wants pruning — then one per `policy` interval.
///
/// `policy` is re-read on every tick so `config.reload` takes effect without a
/// restart. The loop owns no locks across its sleep; the file walk happens in
/// the persistence layer's blocking pool.
pub fn spawn_pruner<F>(registry: Arc<SessionRegistry>, policy: F) -> tokio::task::JoinHandle<()>
where
    F: Fn() -> PrunePolicy + Send + 'static,
{
    tokio::spawn(async move {
        loop {
            let current = policy();
            // Each pass gets its own task: a panic inside one aborts that pass
            // with a logged `JoinError` instead of ending retention for the
            // process lifetime.
            let pass = {
                let registry = Arc::clone(&registry);
                let current = current.clone();
                tokio::spawn(async move { prune_once(&registry, &current).await })
            };
            if let Err(error) = pass.await {
                error!("[session-maintenance] ERROR: retention pass aborted: {error}");
            }
            tokio::time::sleep(current.interval).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::session_persistence::{
        persist_session_state, PersistedSession, SessionType, CURRENT_SCHEMA_VERSION,
    };
    use std::path::Path;

    fn days_ago(days: i64) -> String {
        (Utc::now() - chrono::Duration::days(days)).to_rfc3339()
    }

    fn write_session(sessions_dir: &Path, session_id: &str, days_old: i64) {
        persist_session_state(
            sessions_dir,
            &PersistedSession {
                schema_version: CURRENT_SCHEMA_VERSION,
                session_id: session_id.to_string(),
                cwd: "/tmp/ws".to_string(),
                model: "test-model".to_string(),
                created_at: days_ago(days_old),
                last_active: days_ago(days_old),
                messages: Vec::new(),
                memory_summary: None,
                session_type: SessionType::User,
                parent_id: None,
            },
        )
        .unwrap();
    }

    fn registry_in(dir: &Path) -> SessionRegistry {
        SessionRegistry::with_persistence_dir(dir.join("sessions"))
    }

    #[test]
    fn policy_defaults_are_documented_values() {
        let policy = PrunePolicy::default();
        assert_eq!(policy.after_days, DEFAULT_ARCHIVE_AGE_DAYS);
        assert_eq!(policy.interval.as_secs(), 6 * 3600);
    }

    #[test]
    fn policy_reads_the_config_knobs() {
        let config = KervanConfig {
            session_retention_days: 30,
            session_prune_interval_hours: 2,
            ..KervanConfig::default()
        };
        let policy = PrunePolicy::from_config(&config);
        assert_eq!(policy.after_days, 30);
        assert_eq!(policy.interval.as_secs(), 2 * 3600);
    }

    #[test]
    fn zero_config_values_degrade_instead_of_pruning_everything() {
        let policy = PrunePolicy::new(0, 0);
        assert_eq!(policy.after_days, DEFAULT_ARCHIVE_AGE_DAYS);
        assert_eq!(policy.interval, PrunePolicy::default().interval);
    }

    #[test]
    fn an_absurd_window_is_clamped_instead_of_going_negative() {
        // `u64::MAX as i64` is -1: unclamped, every row would look stale and one
        // pass would archive every session on disk.
        let policy = PrunePolicy::new(u64::MAX, 1);
        assert_eq!(policy.after_days, MAX_RETENTION_DAYS);
        assert_eq!(
            i64::try_from(policy.after_days).expect("clamped window fits i64"),
            3_650
        );
    }

    #[tokio::test]
    async fn a_restore_in_flight_blocks_the_pass() {
        // The live-set snapshot is only sound if no session can be created or
        // restored between the snapshot and the walk; `lifecycle_guard` is what
        // closes that window, and this test fails if a pass stops taking it.
        let dir = crate::test_support::CanonTestDir::new();
        let registry = std::sync::Arc::new(registry_in(dir.path()));
        write_session(registry.persistence_dir(), "dead-1", 8);

        let guard = registry.lifecycle_guard().await;
        let for_task = std::sync::Arc::clone(&registry);
        let handle =
            tokio::spawn(async move { prune_once(&for_task, &PrunePolicy::default()).await });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !handle.is_finished(),
            "a pass must wait for the in-flight restore to finish"
        );
        drop(guard);
        assert_eq!(handle.await.unwrap(), vec!["dead-1".to_string()]);
    }
}
