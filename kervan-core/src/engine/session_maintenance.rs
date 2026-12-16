//! Bounded retention for the on-disk session registry (#805) and live
//! transcripts (#1171).
//!
//! The archiver could always move a stale row into `archive/`, but its only
//! entry point (`SessionRegistry::archive_stale`/`archive_stale_default`) had
//! no callers of its own, so the index grew forever and the `sessionsList` RPC
//! faithfully reported dead sessions. This module is that caller — one pass at
//! startup and then on a fixed cadence. The same pass bounds oversized live
//! transcripts/snapshots and deletes expired archived generations.
//!
//! Two invariants shape it:
//!
//! * **A live session is never archived.** Age is a heuristic about absence,
//!   and the daemon knows better: every pass takes the registry lifecycle lock,
//!   snapshots the sessions it holds in memory (idle, attached, or mid-turn),
//!   and hands that set to the archive walk, so those ids are exempt regardless
//!   of their timestamps — and no restore can slip in between the snapshot and
//!   the walk. Oversized live transcripts are compacted only while an idle
//!   session's submitter slot is held for maintenance and every rewrite
//!   candidate is reserved in the registry (restores and cleanup wait out the
//!   reservation); a mid-turn session is skipped and retried next pass.
//! * **Maintenance is observable.** Each pass records how many rows it removed
//!   and when, and logs an unconditional summary line with counts and bytes so
//!   "nothing to prune" is distinguishable from "the pass never ran".

use std::collections::HashSet;
use std::io;
use std::sync::Arc;

use chrono::Utc;
use tracing::{error, warn};

use super::session_archive_prune::{prune_archive_with_bytes, ArchivePruneOutcome};
use super::session_dirs;
use super::session_persistence;
use super::session_prune_policy::MAINTENANCE_SUBMITTER;
use super::session_transcript_maintenance::{
    bound_live_transcripts_for, measure_session_footprint, oversized_session_ids,
    TranscriptBoundOutcome,
};
use super::session_transcript_reservation::TranscriptMaintenanceGuard;
use super::shared_session::SessionRegistry;

pub use super::session_prune_policy::{
    PrunePolicy, DEFAULT_PRUNE_INTERVAL_HOURS, MAX_RETENTION_DAYS,
};

pub use super::session_archive_prune::{prune_archive, MAX_ARCHIVE_PRUNE_PER_PASS};

/// Run one retention pass and record its outcome.
///
/// Returns the session ids archived: index rows removed plus stale orphan
/// transcripts moved out of the sessions directory. A failed pass records an
/// empty batch and a warning, and still advances `last_prune_at` — it means
/// "last attempt", so `health` can tell "ran, archived nothing" from "never
/// ran" (`kervan sessions` only prints the counters once something has been
/// archived).
pub async fn prune_once(registry: &SessionRegistry, policy: &PrunePolicy) -> Vec<String> {
    let sessions_dir = registry.persistence_dir().clone();
    // No state root: nothing to prune, and `parent()` would be `None`, so the
    // sweep could otherwise reach a cwd-relative `./archive` (#669).
    if sessions_dir.as_os_str().is_empty() {
        crate::log_lifecycle!(
            info,
            "[session-maintenance] prune pass skipped: no state root"
        );
        return Vec::new();
    }
    // Candidate scan and footprint measurement are blocking file walks: run
    // them before taking the registry lifecycle lock.
    let candidates_dir = sessions_dir.clone();
    let max_bytes = policy.transcript_max_bytes;
    let transcript_candidates =
        tokio::task::spawn_blocking(move || oversized_session_ids(&candidates_dir, max_bytes))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
    let sizes_dir = sessions_dir.clone();
    let sizes_before = tokio::task::spawn_blocking(move || measure_session_footprint(&sizes_dir))
        .await
        .unwrap_or_default();

    // Held across the archive walk: see `SessionRegistry::lifecycle_guard`.
    let _lifecycle = registry.lifecycle_guard().await;
    let state_root = sessions_dir.parent().unwrap_or(&sessions_dir);
    if session_dirs::other_daemon_owns(state_root) {
        // The keep set is process-scoped: another daemon's live sessions are
        // absent from ours, so age alone would archive them (#812).
        warn!(
            "[session-maintenance] another live daemon owns state root {}; skipping prune pass",
            state_root.display()
        );
        registry.record_prune(0, Utc::now().to_rfc3339()).await;
        crate::log_lifecycle!(
            info,
            skipped_other_daemon = true,
            "[session-maintenance] prune pass complete"
        );
        return Vec::new();
    }

    let keep: HashSet<String> = registry.live_session_ids().await;
    let result = session_persistence::archive_stale_sessions_async(
        sessions_dir.clone(),
        policy.after_days,
        keep,
    )
    .await;
    let pruned = match result {
        Ok(pruned) => pruned,
        Err(error) => {
            warn!("[session-maintenance] WARNING: prune pass failed: {error}");
            Vec::new()
        }
    };
    let pruned_bytes: u64 = pruned.iter().filter_map(|id| sizes_before.get(id)).sum();

    // Reserve the oversized candidates to rewrite while still holding the
    // lifecycle lock: live idle sessions get the submitter sentinel, and every
    // reserved id blocks restore/create until the guard drops after the
    // blocking rewrite (even on cancellation or panic). Non-candidates keep
    // accepting turns and mid-turn candidates are skipped and retried.
    let live_sessions = registry.live_sessions().await;
    let mut maintenance_sessions = Vec::new();
    let mut skip_ids = HashSet::new();
    for (id, session) in live_sessions {
        if !transcript_candidates.contains(&id) {
            continue;
        }
        if session.try_acquire_submitter(MAINTENANCE_SUBMITTER).await {
            maintenance_sessions.push(session);
        } else {
            skip_ids.insert(id);
        }
    }
    let reserved_ids: Vec<String> = transcript_candidates
        .iter()
        .filter(|id| !skip_ids.contains(*id))
        .cloned()
        .collect();
    let guard = TranscriptMaintenanceGuard::new(registry, maintenance_sessions, reserved_ids);
    drop(_lifecycle); // a large prune must not block new sessions (#861)

    let bound_dir = sessions_dir.clone();
    let candidates = transcript_candidates;
    let bound_result = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        bound_live_transcripts_for(&bound_dir, max_bytes, &candidates, &skip_ids)
    })
    .await;

    let bound = match bound_result {
        Ok(Ok(bound)) => bound,
        Ok(Err(error)) => {
            warn!("[session-maintenance] WARNING: transcript bound failed: {error}");
            TranscriptBoundOutcome::default()
        }
        Err(error) => {
            warn!("[session-maintenance] WARNING: transcript bound task aborted: {error}");
            TranscriptBoundOutcome::default()
        }
    };

    // Archive pruning shares this pass, or `archive/` grows forever (#810).
    let archive_dir = sessions_dir.clone();
    let archive_max_days = policy.archive_max_days;
    let archive_result = tokio::task::spawn_blocking(move || {
        let outcome = prune_archive_with_bytes(&archive_dir, archive_max_days)?;
        let remaining = session_persistence::archived_session_count(&archive_dir);
        Ok::<_, io::Error>((outcome, remaining))
    })
    .await;
    let (archive_outcome, archive_remaining) = match archive_result {
        Ok(Ok((outcome, remaining))) => (outcome, remaining),
        Ok(Err(error)) => {
            warn!("[session-maintenance] WARNING: archive prune failed: {error}");
            (ArchivePruneOutcome::default(), 0)
        }
        Err(error) => {
            warn!("[session-maintenance] WARNING: archive prune task aborted: {error}");
            (ArchivePruneOutcome::default(), 0)
        }
    };

    registry
        .record_prune(pruned.len(), Utc::now().to_rfc3339())
        .await;
    if !pruned.is_empty() {
        crate::log_lifecycle!(
            info,
            count = pruned.len(),
            bytes = pruned_bytes,
            after_days = policy.after_days,
            "[session-maintenance] archived stale session rows"
        );
    }
    crate::log_lifecycle!(
        info,
        pruned = pruned.len(),
        pruned_bytes,
        compacted_sessions = bound.compacted_sessions,
        transcript_bytes_before = bound.bytes_before,
        transcript_bytes_after = bound.bytes_after,
        transcript_bytes_reclaimed = bound.bytes_reclaimed(),
        dropped_messages = bound.dropped_messages,
        truncated_messages = bound.truncated_messages,
        skipped_live_sessions = bound.skipped_live,
        archive_deleted = archive_outcome.deleted,
        archive_deleted_bytes = archive_outcome.deleted_bytes,
        archive_remaining,
        after_days = policy.after_days,
        archive_max_days = policy.archive_max_days,
        transcript_max_bytes = policy.transcript_max_bytes,
        "[session-maintenance] prune pass complete"
    );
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
#[path = "session_maintenance_tests.rs"]
mod tests;
