//! Report the previous process's crash artifact on the next boot (#807).
//!
//! `logging::install_panic_hook` writes `<state root>/crash/<timestamp>-<pid>.json`
//! when a kervan-core process panics (the daemon, but also a one-shot
//! `kervan-core trust add` — the same hook, the same directory). Until this
//! module existed nothing ever read those files back: the operator had to know
//! the directory, find the newest file and correlate the pid by hand. The hook
//! is fine — the reader was missing.
//!
//! Four rules shape the reader:
//!
//! * **Its own files only.** A name is an artifact only when it is exactly what
//!   the hook writes — `<YYYYMMDD>T<HHMMSS>.<mmm>Z-<pid>.json`
//!   ([`artifact::is_artifact_name`]). Without that predicate a stray
//!   `notes.json` sorts after a real artifact, becomes "the last crash", and
//!   buries the genuine one forever; and it is the fixed width of that name that
//!   makes lexicographic order chronological order.
//! * **Shallow, bounded memory.** One streaming `read_dir`, no recursion, at
//!   most [`MAX_SCANNED_ENTRIES`] entries visited; the marker keeps at most
//!   [`MAX_REMEMBERED`] announced names. The body read is capped at
//!   [`MAX_ARTIFACT_BYTES`], so a giant file cannot be parsed on the boot path.
//! * **Bounded, non-destructive retention.** Reporting records the names it
//!   reported in a `.reported.json` marker next to them (temp + rename, so a
//!   crash mid-write cannot tear it), and once more than
//!   [`rotate::MAX_RETAINED_CRASH_FILES`] raw artifacts exist, already-announced
//!   files beyond the cap are folded into `crash/archive.jsonl`. Unannounced
//!   artifacts are never removed.
//! * **Small and scrubbed.** A payload carries timestamp, pid, version and the
//!   first line of the panic message — each scrubbed through `WireScrubber`
//!   (the hook scrubs on the way in, but the journal and the pre-handshake
//!   `health` reply are read as safe channels) and capped at
//!   [`MAX_MESSAGE_CHARS`] *including* the ellipsis. The backtrace stays on
//!   disk: it is large, and only useful to someone already reading the file.
//!
//! A missing, unreadable or empty crash directory is silence, not an error: the
//! normal case is that nothing crashed.

use std::path::{Path, PathBuf};

use serde::Serialize;

mod artifact;
pub(crate) use artifact::strip_format_controls;
mod marker;
#[cfg(test)]
mod marker_tests;
#[cfg(test)]
mod payload_tests;
pub mod rotate;
#[cfg(test)]
mod scan_tests;
#[cfg(test)]
mod summary_tests;
#[cfg(test)]
mod test_support;

pub use rotate::{MAX_ARCHIVE_BYTES, MAX_RETAINED_CRASH_FILES};

/// Cap on the message kept in a payload, ellipsis included.
pub const MAX_MESSAGE_CHARS: usize = 240;

/// How many announced names the `.reported.json` marker keeps.
pub const MAX_REMEMBERED: usize = 64;

/// Upper bound on directory entries visited by one scan, junk included (the
/// name filter runs after this counter). Well above any real crash history, low
/// enough that a pathological directory cannot stall boot.
pub const MAX_SCANNED_ENTRIES: usize = 4096;

/// Upper bound on the bytes read from one artifact before giving up on its body.
/// Large enough for a debug-build backtrace, small enough to parse cheaply.
pub const MAX_ARTIFACT_BYTES: u64 = 256 * 1024;

/// One crash artifact, reduced to what an operator needs to place it in time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CrashSummary {
    /// RFC 3339 timestamp recorded by the hook.
    pub timestamp: String,
    /// Process id of the kervan-core process that died.
    pub pid: u32,
    /// Version that process was running.
    pub version: String,
    /// First line of the (scrubbed) panic message.
    pub message: String,
}

/// What the crash directory says about previous runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrashReport {
    /// Newest artifact on disk, whichever kervan-core process wrote it.
    pub last_crash: Option<CrashSummary>,
    /// File name of `last_crash`.
    pub last_crash_name: Option<String>,
    /// Whether that name was already recorded in the marker before this scan.
    pub last_crash_reported: bool,
    /// Artifacts on disk besides `last_crash`.
    pub other_artifacts: usize,
    /// True when the directory held more than [`MAX_SCANNED_ENTRIES`] entries
    /// and the scan stopped early (#818).
    pub scan_truncated: bool,
}

impl CrashReport {
    /// The daemon-wide payload fragment. `last_crash` is always present (`null`
    /// when nothing crashed) so a client never has to distinguish "absent" from
    /// "not supported". `scan_truncated` flags directories over
    /// [`MAX_SCANNED_ENTRIES`] (#818).
    pub fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "last_crash": self.last_crash,
            "crash_artifacts": self.reported_artifacts(),
            "scan_truncated": self.scan_truncated,
        })
    }

    /// Artifacts accounted for by this scan.
    pub fn reported_artifacts(&self) -> usize {
        self.other_artifacts + usize::from(self.last_crash.is_some())
    }

    /// Whether the newest artifact is news to this boot: the marker holds the
    /// names that previous boots *announced*, and nothing else does.
    pub fn is_news(&self) -> bool {
        self.last_crash.is_some() && !self.last_crash_reported
    }
}

/// Fold the crash fragment into an existing `health` payload object.
///
/// A no-op when either side is not a JSON object: the health payload is a
/// narrow, pre-handshake-safe document, and a shape it does not have is not a
/// reason to fail the reply. Keys the payload already carries are *not*
/// replaced, so the daemon's own counters always win and a crash field cannot
/// silently shadow one.
pub fn extend_payload(payload: &mut serde_json::Value, report: &CrashReport) {
    let Some(fragment) = report.payload().as_object().cloned() else {
        return;
    };
    let Some(target) = payload.as_object_mut() else {
        return;
    };
    for (key, value) in fragment {
        target.entry(key).or_insert(value);
    }
}

/// `<state root>/crash`, or `None` when the process has no state root (#669).
pub fn crash_dir() -> Option<PathBuf> {
    crate::brand_home::state_dir("crash")
}

/// Scan the process's crash directory. Silent on a missing state root or an
/// unreadable directory: no crash artifacts is the normal case, not a fault.
pub fn scan() -> CrashReport {
    match crash_dir() {
        Some(dir) => scan_dir(&dir),
        None => CrashReport::default(),
    }
}

/// Scan `dir`: hook-shaped regular files only, no recursion, bounded memory.
pub fn scan_dir(dir: &Path) -> CrashReport {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return CrashReport::default();
    };
    let reported = marker::read(&dir.join(marker::MARKER_FILE));
    let mut report = CrashReport::default();
    let mut newest: Option<String> = None;
    let mut visited = 0usize;
    let mut scan_truncated = false;
    for (idx, entry) in read_dir.flatten().enumerate() {
        if idx >= MAX_SCANNED_ENTRIES {
            scan_truncated = true;
            break;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !artifact::is_artifact_name(&name) {
            continue;
        }
        // `symlink_metadata`, and explicitly not the entry's own `file_type`:
        // the hook only ever writes regular files, so anything else is not ours
        // to read.
        match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) if meta.is_file() => {}
            _ => continue,
        }
        // A test's panic artifact lives in a tempdir, but a parallel hook
        // installation can still land one here. Test panics are not crashes of
        // a kervan process and must not displace a real one (#847).
        if artifact::is_test_artifact(&entry.path()) {
            continue;
        }
        visited += 1;
        // Read order is filesystem order, so keep a running maximum instead of
        // sorting: the name is fixed width, so string order is chronological.
        if newest.as_ref().is_none_or(|current| name > *current) {
            newest = Some(name);
        }
    }
    report.last_crash_reported = newest.as_ref().is_some_and(|name| reported.contains(name));
    if let Some(name) = newest.as_deref() {
        let scrubber = crate::mesh::wire_scrubber::WireScrubber::default();
        report.last_crash = Some(artifact::summarize(name, &dir.join(name), &scrubber));
    }
    report.last_crash_name = newest;
    report.other_artifacts = visited.saturating_sub(1);
    report.scan_truncated = scan_truncated;
    report
}

/// Record that this boot announced the newest artifact.
///
/// The marker holds exactly the names a journal line has already named — one
/// per boot that had news — so "already announced" and "in the marker" are the
/// same statement. Nothing is marked that was not announced, and the name this
/// boot announced is never dropped when the bound trims the oldest entries: a
/// dropped name would be re-announced on every restart, forever.
///
/// Best-effort and idempotent: a boot with no news writes nothing at all, so the
/// marker is left exactly as the boot that made the announcement found it. An
/// unwritable marker costs a repeated announcement, never a lost artifact.
pub(crate) fn mark_reported(dir: &Path, report: &CrashReport) {
    let Some(newest) = report.last_crash_name.as_ref() else {
        return;
    };
    if !report.is_news() {
        return;
    }
    let marker = dir.join(marker::MARKER_FILE);
    let mut known = marker::read(&marker);
    if !known.contains(newest) {
        known.push(newest.clone());
    }
    known.sort();
    known.dedup();
    if known.len() > MAX_REMEMBERED {
        let mut excess = known.len() - MAX_REMEMBERED;
        known.retain(|name| {
            // Oldest first, but never the name this boot just announced.
            if excess > 0 && name != newest {
                excess -= 1;
                return false;
            }
            true
        });
    }
    marker::write(&marker, &known);
}

/// Log the boot announcement, when the newest artifact is news to this boot.
///
/// One line, one artifact: a boot with three unreported crashes names the newest
/// and counts the rest through `health`, because a journal is a timeline, not a
/// report. `report_previous_run` calls this for the daemon only — a foreground
/// kervan-core reaches the same startup path, and marking there would consume
/// the announcement its daemon never made.
pub(crate) fn announce(report: &CrashReport) {
    if !report.is_news() {
        return;
    }
    let Some(crash) = report.last_crash.as_ref() else {
        return;
    };
    crate::log_lifecycle!(
        warn,
        pid = crash.pid,
        version = %crash.version,
        timestamp = %crash.timestamp,
        "previous kervan-core run crashed: {}",
        crash.message
    );
}

/// The daemon's one-shot boot step: announce the crash, then record what was
/// reported. Daemon-only on purpose — every kervan-core process shares the state
/// root, and a non-daemon run that marked the artifacts would consume the
/// announcement its daemon never made.
pub fn report_previous_run(report: &CrashReport, is_daemon: bool) {
    if !is_daemon {
        return;
    }
    announce(report);
    if let Some(dir) = crash_dir() {
        mark_reported(&dir, report);
        rotate::rotate_reported(&dir);
    }
}
