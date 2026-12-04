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

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use tracing::{error, info, warn};

use super::session_dirs;
use super::session_persistence::{self, DEFAULT_ARCHIVE_AGE_DAYS, DEFAULT_ARCHIVE_MAX_DAYS};
use super::shared_session::SessionRegistry;
use crate::config::KervanConfig;

/// Cadence of the retention pass when `session_prune_interval_hours` is unset.
pub const DEFAULT_PRUNE_INTERVAL_HOURS: u64 = 6;

/// Upper bound on the retention window (10 years). Anything larger is a typo,
/// and it would overflow the archiver's `i64` day arithmetic.
pub const MAX_RETENTION_DAYS: u64 = 3_650;

/// Upper bound on archived generations deleted in one pass. Keeps a huge
/// archive from monopolising a blocking-pool worker (#810).
pub const MAX_ARCHIVE_PRUNE_PER_PASS: usize = 64;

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
    /// Archived generations older than this are deleted from `archive/`.
    pub archive_max_days: u64,
}

impl Default for PrunePolicy {
    fn default() -> Self {
        Self {
            after_days: DEFAULT_ARCHIVE_AGE_DAYS,
            interval: Duration::from_secs(DEFAULT_PRUNE_INTERVAL_HOURS * 3600),
            archive_max_days: DEFAULT_ARCHIVE_MAX_DAYS,
        }
    }
}

impl PrunePolicy {
    /// Read the policy from the merged config.
    pub fn from_config(config: &KervanConfig) -> Self {
        Self::new(
            config.session_retention_days,
            config.session_prune_interval_hours,
            config.session_archive_max_days,
        )
    }

    /// Build a policy from raw config values. A zero in any slot is a
    /// misconfiguration, not an instruction: `0` days would archive every row
    /// with any age at all (or delete the whole archive), and `0` intervals
    /// would spin. Each degrades to its documented default, and a window beyond
    /// [`MAX_RETENTION_DAYS`] is clamped down — an absurd `u64` would otherwise
    /// reach the archiver's date arithmetic as a negative duration and archive
    /// everything.
    pub fn new(after_days: u64, interval_hours: u64, archive_max_days: u64) -> Self {
        let default = Self::default();
        let after_days = if after_days == 0 {
            default.after_days
        } else {
            after_days.min(MAX_RETENTION_DAYS)
        };
        let archive_max_days = if archive_max_days == 0 {
            default.archive_max_days
        } else {
            archive_max_days.min(MAX_RETENTION_DAYS)
        };
        let interval_secs = if interval_hours == 0 {
            default.interval.as_secs()
        } else {
            interval_hours.saturating_mul(3600)
        };
        Self {
            after_days,
            interval: Duration::from_secs(interval_secs),
            archive_max_days,
        }
    }
}

/// Filename stem of one archived artifact, or `None` for files the archive
/// does not manage. Generations use `<id>.<n>` stems, so all artifacts of one
/// generation are grouped and deleted together.
fn archive_stem(name: &std::ffi::OsStr, is_dir: bool) -> Option<&str> {
    let name = name.to_str()?;
    if is_dir {
        return Some(name);
    }
    // Longest suffix first: `.baseline.json` and `.memory.md` must group with
    // their generation, not fall through to the shorter `.json`/`.jsonl`.
    for suffix in [".baseline.json", ".memory.md", ".jsonl", ".json"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return Some(stem);
        }
    }
    None
}

/// Delete archived generations older than `max_days`, judged by the newest
/// mtime of each generation's artifacts. Bounded to
/// [`MAX_ARCHIVE_PRUNE_PER_PASS`] generations per pass and idempotent: a
/// second pass finds nothing left. Never touches the live sessions directory.
///
/// Returns the number of files/directories deleted.
pub fn prune_archive(sessions_dir: &Path, max_days: u64) -> io::Result<usize> {
    // No state root: never derive a cwd-relative `./archive` (#669). Mirrors
    // the guard in `archive_stale_sessions_keeping`.
    if sessions_dir.as_os_str().is_empty() {
        return Ok(0);
    }
    // Same footgun guard as the archiver: callers clamp, but a direct `0`
    // would otherwise empty the whole archive.
    let max_days = if max_days == 0 {
        DEFAULT_ARCHIVE_MAX_DAYS
    } else {
        max_days.min(MAX_RETENTION_DAYS)
    };
    let archive = session_persistence::archive_dir(sessions_dir);
    let root_meta = match fs::symlink_metadata(&archive) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session archive path is not a directory",
        ));
    }

    let max_age = Duration::from_secs(max_days.saturating_mul(86_400));
    let now = SystemTime::now();
    let mut generations: HashMap<String, (SystemTime, Vec<(std::path::PathBuf, bool)>)> =
        HashMap::new();
    for entry in fs::read_dir(&archive)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warn!("[session-maintenance] WARNING: unreadable archive entry: {error}");
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        // A symlink in the archive is never followed or deleted through.
        if file_type.is_symlink() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(stem) = archive_stem(&file_name, file_type.is_dir()) else {
            continue;
        };
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let group = generations
            .entry(stem.to_string())
            .or_insert((modified, Vec::new()));
        if modified > group.0 {
            group.0 = modified;
        }
        group.1.push((entry.path(), file_type.is_dir()));
    }

    let mut expired: Vec<_> = generations
        .into_iter()
        .filter(|(_, (newest, _))| {
            now.duration_since(*newest)
                .map(|age| age > max_age)
                .unwrap_or(false)
        })
        .collect();
    expired.sort_by_key(|(_, (newest, _))| *newest);

    let mut deleted = 0;
    for (stem, (_, artifacts)) in expired.into_iter().take(MAX_ARCHIVE_PRUNE_PER_PASS) {
        let mut complete = true;
        for (path, is_dir) in artifacts {
            let result = if is_dir {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match result {
                Ok(()) => deleted += 1,
                Err(error) => {
                    warn!(
                        "[session-maintenance] WARNING: could not delete archived {stem} at {}: {error}",
                        path.display()
                    );
                    complete = false;
                }
            }
        }
        if complete {
            info!(session_id = %stem, "[session-maintenance] deleted expired archived generation");
        }
    }
    Ok(deleted)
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
    let sessions_dir = registry.persistence_dir().clone();
    // No state root: nothing to prune, and `parent()` would be `None`, so the
    // sweep could otherwise reach a cwd-relative `./archive` (#669).
    if sessions_dir.as_os_str().is_empty() {
        return Vec::new();
    }
    // Held across the walk: see `SessionRegistry::lifecycle_guard`.
    let _lifecycle = registry.lifecycle_guard().await;
    let state_root = sessions_dir.parent().unwrap_or(&sessions_dir);
    if session_dirs::other_daemon_owns(state_root) {
        // The keep set is process-scoped: another daemon's live sessions are
        // absent from ours, so age alone would archive them (#812).
        warn!(
            "[session-maintenance] another live daemon owns state root {}; skipping retention pass",
            state_root.display()
        );
        registry.record_prune(0, Utc::now().to_rfc3339()).await;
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
            warn!("[session-maintenance] WARNING: retention pass failed: {error}");
            Vec::new()
        }
    };

    // The archiver is done; release the lifecycle lock before deleting expired
    // generations so a large prune cannot block live session creation (#861).
    drop(_lifecycle);

    // Archive pruning is part of the same pass: a retention window without it
    // leaves `archive/` growing forever (#810). Never deletes live sessions.
    let archive_dir = sessions_dir.clone();
    let archive_max_days = policy.archive_max_days;
    match tokio::task::spawn_blocking(move || {
        let deleted = prune_archive(&archive_dir, archive_max_days)?;
        // Report the surviving archive size so an operator can see the tier is
        // actually bounded without a separate RPC (#810).
        Ok::<_, std::io::Error>((
            deleted,
            session_persistence::archived_session_count(&archive_dir),
        ))
    })
    .await
    {
        Ok(Ok((deleted, remaining))) => {
            if deleted > 0 {
                info!(
                    count = deleted,
                    after_days = archive_max_days,
                    remaining,
                    "[session-maintenance] deleted expired archived generations"
                );
            } else {
                info!(
                    remaining,
                    "[session-maintenance] archive within the retention window"
                );
            }
        }
        Ok(Err(error)) => warn!("[session-maintenance] WARNING: archive prune failed: {error}"),
        Err(error) => warn!("[session-maintenance] WARNING: archive prune task aborted: {error}"),
    }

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
#[path = "session_maintenance_tests.rs"]
mod tests;
