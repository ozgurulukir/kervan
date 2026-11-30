//! Report the previous process's crash artifact on the next boot (#807).
//!
//! `logging::install_panic_hook` writes `<state root>/crash/<timestamp>-<pid>.json`
//! when the daemon panics. Until this module existed nothing ever read those
//! files back: the operator had to know the directory, find the newest file and
//! correlate the pid by hand. The hook is fine — the reader was missing.
//!
//! Three rules shape the reader:
//!
//! * **Bounded and shallow.** One `read_dir`, no recursion, at most
//!   [`MAX_SCANNED_ENTRIES`] entries, regular files only — a symlink in the crash
//!   directory is skipped rather than followed out of it.
//! * **Never destructive.** Reporting does not delete or truncate an artifact;
//!   it records the file name in a `.reported.json` marker next to them so the
//!   next boot can say how many are *new*. The operator keeps every file.
//! * **Small.** A payload carries timestamp, pid, version and the first line of
//!   the panic message. The backtrace stays on disk: it is large, and it is only
//!   useful when someone is already reading the file.
//!
//! A missing, unreadable or empty crash directory is silence, not an error: the
//! normal case is that nothing crashed.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// Upper bound on directory entries inspected by one scan.
pub const MAX_SCANNED_ENTRIES: usize = 256;

/// Cap on the message kept in a payload. One line is enough to name the fault.
pub const MAX_MESSAGE_CHARS: usize = 240;

/// How many file names the `.reported.json` marker remembers.
pub const MAX_REMEMBERED: usize = 64;

/// One crash artifact, reduced to what an operator needs to place it in time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CrashSummary {
    /// RFC 3339 timestamp recorded by the hook.
    pub timestamp: String,
    /// Process id of the daemon that died.
    pub pid: u32,
    /// Version the crashed process was running.
    pub version: String,
    /// First line of the (already scrubbed) panic message.
    pub message: String,
}

/// What the crash directory says about previous runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrashReport {
    /// Newest artifact, i.e. the crash that ended the previous process.
    pub last_crash: Option<CrashSummary>,
    /// Artifacts on disk besides `last_crash`, within the bounded scan.
    pub other_artifacts: usize,
    /// Artifacts this process has not announced before (marker-driven).
    pub unreported: usize,
}

impl CrashReport {
    /// The daemon-wide payload fragment. `last_crash` is always present (`null`
    /// when nothing crashed) so a client never has to distinguish "absent" from
    /// "not supported"; the values are the operator's own state root, no config
    /// and no session content.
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
}

/// Fold the crash fragment into an existing `health` payload object.
///
/// A no-op when either side is not a JSON object: the health payload is a
/// narrow, pre-handshake-safe document, and a shape it does not have is not a
/// reason to fail the reply. The three keys are additive — nothing already in
/// the payload is replaced, so a future `crash_*` key cannot silently shadow a
/// session field.
pub fn extend_payload(payload: &mut serde_json::Value, report: &CrashReport) {
    let Some(fragment) = report.payload().as_object().cloned() else {
        return;
    };
    let Some(target) = payload.as_object_mut() else {
        return;
    };
    target.extend(fragment);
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

/// Scan `dir` without following symlinks and without recursing.
pub fn scan_dir(dir: &Path) -> CrashReport {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return CrashReport::default();
    };
    let reported = read_marker(&dir.join(MARKER_FILE));
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten().take(MAX_SCANNED_ENTRIES) {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name == MARKER_FILE || !name.ends_with(".json") {
            continue;
        }
        // `symlink_metadata`, and explicitly not the entry's own `file_type`:
        // the hook only ever writes regular files, so anything else (a symlink
        // an operator or a script left behind) is not ours to read.
        match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) if meta.is_file() => names.push((name, entry.path())),
            _ => continue,
        }
    }
    // Names are `<fixed-width timestamp>-<pid>.json`, so lexicographic order is
    // chronological order — the newest crash sorts last.
    names.sort_by(|left, right| left.0.cmp(&right.0));
    let unreported = names
        .iter()
        .filter(|(name, _)| !reported.contains(name))
        .count();
    let mut report = CrashReport {
        unreported,
        other_artifacts: names.len().saturating_sub(1),
        last_crash: None,
    };
    if let Some((name, path)) = names.pop() {
        // The hook already scrubbed this message on the way to disk, but the
        // summary is *outbound* (journal + pre-handshake `health`), so it is
        // scrubbed again here: an artifact this daemon did not write — older
        // release, hand-edited file — must not get a second chance to leak a
        // key through a channel the operator reads as safe.
        let scrubber = crate::mesh::wire_scrubber::WireScrubber::default();
        report.last_crash = Some(summarize(&name, &path, &scrubber));
    }
    report
}

/// Record that this process has announced the artifacts in `report`.
///
/// Best-effort and idempotent: the marker only ever grows (bounded to the newest
/// [`MAX_REMEMBERED`] names), and an unwritable marker costs a repeated
/// announcement, never a lost artifact.
pub fn mark_reported(dir: &Path, report: &CrashReport) {
    if report.reported_artifacts() == 0 {
        return;
    }
    let marker = dir.join(MARKER_FILE);
    let mut known = read_marker(&marker);
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| name.ends_with(".json") && name != MARKER_FILE)
        .collect();
    names.sort();
    if names.len() > MAX_REMEMBERED {
        names.drain(..names.len() - MAX_REMEMBERED);
    }
    known.extend(names);
    known.sort();
    known.dedup();
    if known.len() > MAX_REMEMBERED {
        known.drain(..known.len() - MAX_REMEMBERED);
    }
    let body = serde_json::json!({ "reported": known });
    if let Ok(bytes) = serde_json::to_vec_pretty(&body) {
        let _ = std::fs::write(&marker, bytes);
        let _ = crate::platform::perms::secure_file(&marker);
    }
}

/// Log the boot announcement for artifacts this process has not reported yet.
/// Called once from the daemon's startup path, so a one-shot CLI run does not
/// shout about a crash it is not responsible for, and a daemon that crashes once
/// does not repeat the same warning on every restart — `health` / `kervan status`
/// keep reporting the crash; the journal only carries the news.
pub fn announce(report: &CrashReport) {
    if report.unreported == 0 {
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
        "[daemon] previous process crashed: {}",
        crash.message
    );
}

/// Marker file name (never read as an artifact).
const MARKER_FILE: &str = ".reported.json";

/// Build a summary from the artifact body, falling back to the file name.
fn summarize(
    name: &str,
    path: &Path,
    scrubber: &crate::mesh::wire_scrubber::WireScrubber,
) -> CrashSummary {
    let body = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let field = |key: &str| -> Option<String> {
        body.as_ref()
            .and_then(|value| value.get(key))
            .and_then(|value| value.as_str())
            .map(str::to_string)
    };
    let (name_timestamp, name_pid) = split_name(name);
    CrashSummary {
        timestamp: field("timestamp").unwrap_or(name_timestamp),
        pid: field("pid")
            .and_then(|pid| pid.parse::<u32>().ok())
            .unwrap_or(name_pid),
        version: field("version").unwrap_or_else(|| "unknown".to_string()),
        // Scrub before capping: capping first could cut a credential in half
        // and leave a fragment no pattern recognises.
        message: field("message")
            .map(|message| first_line(&scrubber.scrub_text(&message)))
            .unwrap_or_else(|| "(panic message unavailable)".to_string()),
    }
}

/// `20261130T210650.123Z-4242.json` → (`20261130T210650.123Z`, 4242).
fn split_name(name: &str) -> (String, u32) {
    let stem = name.strip_suffix(".json").unwrap_or(name);
    match stem.rsplit_once('-') {
        Some((timestamp, pid)) => (timestamp.to_string(), pid.parse().unwrap_or(0)),
        None => (stem.to_string(), 0),
    }
}

/// First line of a panic message, capped so a payload stays small.
fn first_line(message: &str) -> String {
    let line = message.lines().next().unwrap_or("").trim();
    let mut capped: String = line.chars().take(MAX_MESSAGE_CHARS).collect();
    if line.chars().count() > MAX_MESSAGE_CHARS {
        capped.push('…');
    }
    capped
}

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

#[cfg(test)]
mod tests;
