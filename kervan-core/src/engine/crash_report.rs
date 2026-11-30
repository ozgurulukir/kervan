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
//!   most [`MAX_SCANNED_ENTRIES`] entries visited, and only the newest
//!   [`MAX_REMEMBERED`] names retained. The body read is capped at
//!   [`MAX_ARTIFACT_BYTES`], so a giant file cannot be parsed on the boot path.
//! * **Never destructive.** Reporting does not delete or truncate an artifact;
//!   it records the names it reported in a `.reported.json` marker next to them
//!   (temp + rename, so a crash mid-write cannot tear it). The operator keeps
//!   every file.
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
#[cfg(test)]
mod scan_tests;
#[cfg(test)]
mod summary_tests;

/// Cap on the message kept in a payload, ellipsis included.
pub const MAX_MESSAGE_CHARS: usize = 240;

/// How many file names the `.reported.json` marker remembers.
pub const MAX_REMEMBERED: usize = 64;

/// Upper bound on directory entries visited by one scan. Well above any real
/// crash history, low enough that a pathological directory cannot stall boot.
pub const MAX_SCANNED_ENTRIES: usize = 4096;

/// Upper bound on the bytes read from one artifact before giving up on its body.
pub const MAX_ARTIFACT_BYTES: u64 = 64 * 1024;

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
    /// Artifacts on disk besides `last_crash` (all visited, not just remembered).
    pub other_artifacts: usize,
    /// Visited artifacts no boot has reported yet.
    pub unreported: usize,
    /// The newest [`MAX_REMEMBERED`] artifact names, oldest first.
    pub remembered: Vec<String>,
}

impl CrashReport {
    /// The daemon-wide payload fragment. `last_crash` is always present (`null`
    /// when nothing crashed) so a client never has to distinguish "absent" from
    /// "not supported". Sampled once at boot; the values are the operator's own
    /// state root, no config and no session content.
    pub fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "last_crash": self.last_crash,
            "crash_artifacts": self.reported_artifacts(),
            "crash_unreported": self.unreported,
        })
    }

    /// Artifacts accounted for by this scan.
    pub fn reported_artifacts(&self) -> usize {
        self.other_artifacts + usize::from(self.last_crash.is_some())
    }

    /// Whether the newest artifact is news to this boot. Gated on the *newest*
    /// name, not on the unreported count: with more artifacts than the marker
    /// remembers, the oldest fall out of it and would otherwise be re-announced
    /// on every restart while the actual new crash is never named.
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
    let reported = read_marker(&dir.join(MARKER_FILE));
    let scrubber = crate::mesh::wire_scrubber::WireScrubber::default();
    let mut report = CrashReport::default();
    let mut names: Vec<String> = Vec::new();
    let mut visited = 0usize;
    for entry in read_dir.flatten().take(MAX_SCANNED_ENTRIES) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !artifact::is_artifact_name(&name) {
            continue;
        }
        // `symlink_metadata`, and explicitly not the entry's own `file_type`:
        // the hook only ever writes regular files, so anything else is not ours
        // to read. (`artifact::read_body` re-checks the opened handle, so a path
        // swapped between the two calls cannot turn into a directory read.)
        match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) if meta.is_file() => {}
            _ => continue,
        }
        visited += 1;
        if !reported.contains(&name) {
            report.unreported += 1;
        }
        names.push(name);
    }
    // Sort *after* collecting, so "newest" means newest (readdir order is not
    // name order) — and only then drop everything but the newest few.
    names.sort();
    if names.len() > MAX_REMEMBERED {
        names.drain(..names.len() - MAX_REMEMBERED);
    }
    report.last_crash_name = names.last().cloned();
    report.last_crash_reported = report
        .last_crash_name
        .as_ref()
        .is_some_and(|name| reported.contains(name));
    if let Some(name) = report.last_crash_name.as_deref() {
        report.last_crash = Some(artifact::summarize(name, &dir.join(name), &scrubber));
    }
    report.other_artifacts = visited.saturating_sub(1);
    report.remembered = names;
    report
}

/// Record that this process has reported the artifacts in `report`.
///
/// Writes exactly the names the scan reported (never a fresh listing: a second
/// `read_dir` would mark files the scan skipped, and skip files it reported).
/// Best-effort and idempotent: the marker only ever grows (bounded to the newest
/// [`MAX_REMEMBERED`] names), and an unwritable marker costs a repeated
/// announcement, never a lost artifact.
pub(crate) fn mark_reported(dir: &Path, report: &CrashReport) {
    if report.remembered.is_empty() {
        return;
    }
    let marker = dir.join(MARKER_FILE);
    let mut known = read_marker(&marker);
    known.extend(report.remembered.iter().cloned());
    known.sort();
    known.dedup();
    if known.len() > MAX_REMEMBERED {
        known.drain(..known.len() - MAX_REMEMBERED);
    }
    write_marker(&marker, &known);
}

/// Log the boot announcement, when the newest artifact is news to this boot.
///
/// Called once from the daemon's startup path (`start_background_tasks`), which
/// a non-daemon process does not reach; `health` / `kervan status` keep
/// reporting the crash afterwards, so the journal carries only the news.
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
    }
}

/// Marker file name (never read as an artifact — it fails the name check).
const MARKER_FILE: &str = ".reported.json";

fn read_marker(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            value
                .get("reported")
                .and_then(|list| list.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
        })
        .unwrap_or_default()
}

/// Write the marker atomically: a crash mid-write must not leave a torn file
/// that reads as "nothing has been reported" and re-announces everything.
fn write_marker(marker: &Path, names: &[String]) {
    let Ok(bytes) = serde_json::to_vec_pretty(&serde_json::json!({ "reported": names })) else {
        return;
    };
    let tmp = marker.with_extension(format!("tmp-{}", std::process::id()));
    if std::fs::write(&tmp, &bytes).is_err() {
        return;
    }
    let _ = crate::platform::perms::secure_file(&tmp);
    if std::fs::rename(&tmp, marker).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}
