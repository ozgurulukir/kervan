//! Bounded rotation for `<state root>/crash/` (#817).
//!
//! Keeps the newest [`MAX_RETAINED_CRASH_FILES`] artifacts plus **every**
//! artifact whose name is not in the reported marker untouched on disk. Older
//! reported artifacts are folded into `crash/archive.jsonl` (itself size-capped
//! with one `.1` backup) before their individual `.json` files are removed — so
//! nothing is lost if the archive append fails, and `<state root>/crash/` stays
//! well below [`super::MAX_SCANNED_ENTRIES`]. The marker is capped, so a name
//! that aged out of it is indistinguishable from an unreported one and is kept;
//! preservation wins over reclaiming disk.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use serde::Serialize;

use crate::mesh::wire_scrubber::WireScrubber;

use super::{artifact, marker, MAX_SCANNED_ENTRIES};

/// Recent individual crash `.json` files retained on disk.
pub const MAX_RETAINED_CRASH_FILES: usize = 32;

/// Size cap on `crash/archive.jsonl` before rotating to `archive.jsonl.1`.
pub const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024;

pub(super) const ARCHIVE_FILE: &str = "archive.jsonl";
const ARCHIVE_BACKUP: &str = "archive.jsonl.1";

#[derive(Serialize)]
struct ArchivedCrash<'a> {
    file: &'a str,
    timestamp: String,
    pid: u32,
    version: String,
    message: String,
}

/// Fold older, already-announced crash artifacts into `crash/archive.jsonl`.
///
/// Only names present in the `.reported.json` marker are eligible. An empty
/// marker (no crash has ever been announced) archives nothing, and neither does
/// an artifact that was never announced even when it is older than a reported
/// one: comparing names against a newest-reported cutoff used to delete files
/// the operator had never seen reported.
/// The marker holds at most [`super::MAX_REMEMBERED`] names, so a once-reported
/// name that has aged out is deliberately kept — it cannot be told apart from
/// an unreported artifact, and preserving it is the safe direction.
pub(crate) fn rotate_reported(dir: &Path) {
    let reported = marker::read(&dir.join(marker::MARKER_FILE));
    if reported.is_empty() {
        return;
    }
    let reported_set: HashSet<String> = reported.into_iter().collect();

    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names = Vec::new();
    for entry in read_dir.flatten().take(MAX_SCANNED_ENTRIES) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !artifact::is_artifact_name(&name) {
            continue;
        }
        if matches!(std::fs::symlink_metadata(entry.path()), Ok(m) if m.is_file()) {
            names.push(name);
        }
    }
    if names.len() <= MAX_RETAINED_CRASH_FILES {
        return;
    }
    names.sort();

    let excess = names.len() - MAX_RETAINED_CRASH_FILES;
    let candidates: Vec<&String> = names[..excess]
        .iter()
        .filter(|name| reported_set.contains(*name))
        .collect();
    if candidates.is_empty() {
        return;
    }

    let archive_path = dir.join(ARCHIVE_FILE);
    if matches!(std::fs::symlink_metadata(&archive_path), Ok(m) if !m.is_file()) {
        crate::log_lifecycle!(
            warn,
            path = %archive_path.display(),
            "crash archive path is not a regular file; skipping rotation"
        );
        return;
    }
    rotate_archive_if_oversized(&archive_path, dir.join(ARCHIVE_BACKUP).as_path());
    let mut archive = match open_archive_append(&archive_path) {
        Ok(file) => file,
        Err(error) => {
            crate::log_lifecycle!(
                warn,
                path = %archive_path.display(),
                error = %error,
                "could not open crash archive; keeping individual artifacts"
            );
            return;
        }
    };
    if !matches!(archive.metadata(), Ok(m) if m.is_file()) {
        crate::log_lifecycle!(
            warn,
            path = %archive_path.display(),
            "opened crash archive is not a regular file; skipping rotation"
        );
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = archive.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    let scrubber = WireScrubber::default();

    for name in candidates {
        let path = dir.join(name);
        let summary = artifact::summarize(name, &path, &scrubber);
        let record = ArchivedCrash {
            file: name,
            timestamp: summary.timestamp,
            pid: summary.pid,
            version: summary.version,
            message: summary.message,
        };
        let Ok(line) = serde_json::to_string(&record) else {
            continue;
        };
        if let Err(error) = writeln!(archive, "{line}").and_then(|()| archive.flush()) {
            crate::log_lifecycle!(
                warn,
                path = %archive_path.display(),
                error = %error,
                "could not append crash archive; keeping remaining artifacts"
            );
            return;
        }
        if let Err(error) = std::fs::remove_file(&path) {
            crate::log_lifecycle!(
                warn,
                path = %path.display(),
                error = %error,
                "could not remove rotated crash artifact"
            );
        }
    }
}

#[cfg(unix)]
fn open_archive_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_archive_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn rotate_archive_if_oversized(archive_path: &Path, backup_path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(archive_path) else {
        return;
    };
    if meta.is_file() && meta.len() >= MAX_ARCHIVE_BYTES {
        let _ = std::fs::rename(archive_path, backup_path);
    }
}
