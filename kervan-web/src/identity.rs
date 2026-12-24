//! Build identity and half-upgrade detection, ported from
//! `gateways/web/src/buildIdentity.ts` to the Rust binary.
//!
//! A compiled binary does not load source modules at runtime, so a newer
//! `src/*.rs` file means the running binary predates the source: the warning
//! asks for a rebuild and restart rather than a restart alone. On installs
//! there is no checkout to watch (#1297), so the deployed artifacts are
//! watched too: the running executable and the served UI bundle. A deployed
//! file replaced after `started_at` means this process holds the old bytes
//! (binary) or may serve a stale bundle, and only a restart picks it up.

use chrono::{DateTime, SecondsFormat, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// Shared never-set flag so the non-cancellable wrappers reuse one code
/// path. Private behind an accessor: a write to it would silently cancel
/// every non-cancellable walk in the process (#1329 review).
static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn never_cancelled() -> &'static AtomicBool {
    &NEVER_CANCELLED
}

pub const STALENESS_INTERVAL: Duration = Duration::from_secs(60);
/// Cap on files named in a staleness warning before the rest fold into a count.
pub const MAX_NAMED_FILES: usize = 8;
/// Maximum directory recursion depth for staleness walks (#1319).
pub const MAX_WALK_DEPTH: usize = 32;
/// Maximum directory entries inspected per staleness walk (#1319).
pub const MAX_WALK_ENTRIES: usize = 50_000;

#[derive(Clone, Copy, Debug)]
pub struct BuildIdentity {
    pub version: &'static str,
    pub started_at: SystemTime,
}

impl BuildIdentity {
    pub fn boot() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            started_at: SystemTime::now(),
        }
    }

    pub fn line(&self) -> String {
        format!(
            "kervan-web build {}, started {}",
            self.version,
            iso8601(self.started_at)
        )
    }
}

/// JS-compatible ISO-8601 UTC with exactly three fractional digits.
pub fn iso8601(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `.rs` files under `src_dir` newer than `started_at`, absolute and sorted.
/// Unreadable directories and files that vanish before their metadata is read
/// are skipped: this is a diagnostic, never a startup failure.
pub fn newer_sources(src_dir: &Path, started_at: SystemTime) -> Vec<PathBuf> {
    newer_sources_bounded(src_dir, started_at, MAX_WALK_DEPTH, MAX_WALK_ENTRIES)
}

pub(crate) fn newer_sources_bounded(
    src_dir: &Path,
    started_at: SystemTime,
    max_depth: usize,
    max_entries: usize,
) -> Vec<PathBuf> {
    newer_sources_bounded_cancellable(
        src_dir,
        started_at,
        max_depth,
        max_entries,
        never_cancelled(),
    )
    .unwrap_or_default()
}

/// Cancellable form of [`newer_sources_bounded`] (#1329): `None` means the
/// walk stopped early because `cancel` was set — a partial scan must not be
/// mistaken for "nothing is newer". Checked once per directory entry so a
/// shutdown-flagged walk stops between syscalls, not mid-`read_dir`.
pub(crate) fn newer_sources_bounded_cancellable(
    src_dir: &Path,
    started_at: SystemTime,
    max_depth: usize,
    max_entries: usize,
    cancel: &AtomicBool,
) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut visited = 0;
    let completed = walk(
        src_dir,
        started_at,
        0,
        max_depth,
        max_entries,
        &mut visited,
        &mut found,
        cancel,
    );
    if !completed {
        return None;
    }
    found.sort();
    Some(found)
}

/// Returns `false` when `cancel` aborted the walk before it finished.
#[allow(clippy::too_many_arguments)]
fn walk(
    dir: &Path,
    started_at: SystemTime,
    depth: usize,
    max_depth: usize,
    max_entries: usize,
    visited: &mut usize,
    found: &mut Vec<PathBuf>,
    cancel: &AtomicBool,
) -> bool {
    // Check before touching the filesystem: an empty or unreadable tree must
    // still report "cancelled", not a completed empty scan (#1329 review).
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if *visited >= max_entries {
            return true;
        }
        *visited += 1;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < max_depth
                && !walk(
                    &path,
                    started_at,
                    depth + 1,
                    max_depth,
                    max_entries,
                    visited,
                    found,
                    cancel,
                )
            {
                return false;
            }
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            if let Ok(true) = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .map(|modified| modified > started_at)
            {
                found.push(std::path::absolute(&path).unwrap_or(path));
            }
        }
    }
    true
}

/// Mtime of `path`, or `None` when missing/unreadable. The staleness cause
/// carries the exe mtime so a *second* replacement under a still-running
/// process changes the signature and re-warns (M1, PR #1310 review).
pub fn modified_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

/// Newest mtime under `dir` (any file, recursive), or `None` when the tree
/// is absent or holds no file. Pure helper so the UI-assets cause is
/// fixture-testable without a running server.
pub fn newest_mtime_under(dir: &Path) -> Option<SystemTime> {
    newest_mtime_under_bounded(dir, MAX_WALK_DEPTH, MAX_WALK_ENTRIES)
}

pub(crate) fn newest_mtime_under_bounded(
    dir: &Path,
    max_depth: usize,
    max_entries: usize,
) -> Option<SystemTime> {
    newest_mtime_under_bounded_cancellable(dir, max_depth, max_entries, never_cancelled()).flatten()
}

/// Cancellable form of [`newest_mtime_under_bounded`] (#1329): the outer
/// `None` means the walk was aborted by `cancel` (the scan is incomplete, so
/// the inner "no file" answer is not trustworthy); `Some(newest)` is the
/// completed walk's result.
pub(crate) fn newest_mtime_under_bounded_cancellable(
    dir: &Path,
    max_depth: usize,
    max_entries: usize,
    cancel: &AtomicBool,
) -> Option<Option<SystemTime>> {
    let mut newest: Option<SystemTime> = None;
    let mut visited = 0;
    let completed = visit(
        dir,
        0,
        max_depth,
        max_entries,
        &mut visited,
        &mut newest,
        cancel,
    );
    completed.then_some(newest)
}

#[allow(clippy::too_many_arguments)]
fn visit(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    max_entries: usize,
    visited: &mut usize,
    newest: &mut Option<SystemTime>,
    cancel: &AtomicBool,
) -> bool {
    // Check before touching the filesystem: an empty or unreadable tree must
    // still report "cancelled", not a completed empty scan (#1329 review).
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        if *visited >= max_entries {
            return true;
        }
        *visited += 1;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < max_depth
                && !visit(
                    &path,
                    depth + 1,
                    max_depth,
                    max_entries,
                    visited,
                    newest,
                    cancel,
                )
            {
                return false;
            }
        } else if kind.is_file() {
            let modified = entry.metadata().and_then(|meta| meta.modified());
            if let Ok(modified) = modified {
                if newest.is_none_or(|current| modified > current) {
                    *newest = Some(modified);
                }
            }
        }
    }
    true
}

pub use crate::staleness_watch::{
    detect_stale_causes, watch_roots_line, StaleCause, StalenessWatch,
};

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;
