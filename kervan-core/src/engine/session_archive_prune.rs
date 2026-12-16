//! Bounded deletion of expired archived session generations (#810).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tracing::{info, warn};

use super::session_maintenance::MAX_RETENTION_DAYS;
use super::session_persistence::{self, DEFAULT_ARCHIVE_MAX_DAYS};

/// Upper bound on archived generations deleted in one pass. Keeps a huge
/// archive from monopolising a blocking-pool worker (#810).
pub const MAX_ARCHIVE_PRUNE_PER_PASS: usize = 64;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ArchivePruneOutcome {
    pub deleted: usize,
    pub deleted_bytes: u64,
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
    Ok(prune_archive_with_bytes(sessions_dir, max_days)?.deleted)
}

/// As [`prune_archive`], also reporting the bytes removed for lifecycle logs.
pub fn prune_archive_with_bytes(
    sessions_dir: &Path,
    max_days: u64,
) -> io::Result<ArchivePruneOutcome> {
    // No state root: never derive a cwd-relative `./archive` (#669). Mirrors
    // the guard in `archive_stale_sessions_keeping`.
    if sessions_dir.as_os_str().is_empty() {
        return Ok(ArchivePruneOutcome::default());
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
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ArchivePruneOutcome::default())
        }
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
    let mut generations: HashMap<String, (SystemTime, Vec<(PathBuf, bool)>)> = HashMap::new();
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

    let mut outcome = ArchivePruneOutcome::default();
    for (stem, (_, artifacts)) in expired.into_iter().take(MAX_ARCHIVE_PRUNE_PER_PASS) {
        let mut complete = true;
        for (path, is_dir) in artifacts {
            let bytes = artifact_bytes(&path, is_dir);
            let result = if is_dir {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match result {
                Ok(()) => {
                    outcome.deleted += 1;
                    outcome.deleted_bytes += bytes;
                }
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
    Ok(outcome)
}

fn artifact_bytes(path: &Path, is_dir: bool) -> u64 {
    if is_dir {
        return directory_bytes(path, 0);
    }
    fs::symlink_metadata(path)
        .map(|meta| meta.len())
        .unwrap_or(0)
}

fn directory_bytes(path: &Path, depth: u8) -> u64 {
    if depth > 16 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            total += directory_bytes(&entry.path(), depth + 1);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}
