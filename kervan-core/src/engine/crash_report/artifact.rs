//! One crash file → one [`CrashSummary`]: name-shape validation, a bounded
//! body read, and scrub-then-cap on every field it emits.
//!
//! Split from the module root so the scanning/persistence rules and the
//! "what does this file say" rules stay readable on their own.

use std::io::Read;
use std::path::Path;

use crate::mesh::wire_scrubber::WireScrubber;

use super::{CrashSummary, MAX_ARTIFACT_BYTES, MAX_MESSAGE_CHARS};

/// Fallback when the body cannot name a panic at all.
const NO_MESSAGE: &str = "(panic message unavailable)";

/// The only name `logging::write_crash_artifact` produces:
/// `<YYYYMMDD>T<HHMMSS>.<mmm>Z-<pid>.json`.
///
/// Two things depend on this predicate: the fixed width is what makes
/// lexicographic order chronological order, and rejecting everything else keeps
/// a stray `notes.json` from becoming "the last crash".
pub(super) fn is_artifact_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let Some((stamp, pid)) = stem.rsplit_once('-') else {
        return false;
    };
    let stamp = stamp.as_bytes();
    let digits = |bytes: &[u8]| bytes.iter().all(u8::is_ascii_digit);
    stamp.len() == 20
        && digits(&stamp[0..8])
        && stamp[8] == b'T'
        && digits(&stamp[9..15])
        && stamp[15] == b'.'
        && digits(&stamp[16..19])
        && stamp[19] == b'Z'
        && !pid.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && pid.parse::<u32>().is_ok()
}

/// Build a summary from the artifact body, falling back to the name.
pub(super) fn summarize(name: &str, path: &Path, scrubber: &WireScrubber) -> CrashSummary {
    let body = read_body(path);
    let field = |key: &str| -> Option<&str> {
        body.as_ref()
            .and_then(|value| value.get(key))
            .and_then(|value| value.as_str())
    };
    let (name_timestamp, name_pid) = split_name(name);
    // The hook writes `pid` as a JSON number; an older or hand-written artifact
    // may carry it as a string. Read both, then fall back to the name's pid.
    let body_pid = body
        .as_ref()
        .and_then(|value| value.get("pid"))
        .and_then(|value| {
            value
                .as_u64()
                .and_then(|pid| u32::try_from(pid).ok())
                .or_else(|| value.as_str().and_then(|pid| pid.trim().parse().ok()))
        });
    CrashSummary {
        timestamp: field("timestamp")
            .and_then(|value| clean(scrubber, value))
            .unwrap_or(name_timestamp),
        pid: body_pid.unwrap_or(name_pid),
        version: field("version")
            .and_then(|value| clean(scrubber, value))
            .unwrap_or_else(|| "unknown".to_string()),
        message: field("message")
            .and_then(|value| clean(scrubber, value))
            .unwrap_or_else(|| NO_MESSAGE.to_string()),
    }
}

/// `20261130T210650.123Z-4242.json` → (`20261130T210650.123Z`, 4242).
///
/// Only ever called on a name [`is_artifact_name`] accepted, so both halves are
/// shape-checked before they reach a payload.
fn split_name(name: &str) -> (String, u32) {
    let stem = name.strip_suffix(".json").unwrap_or(name);
    match stem.rsplit_once('-') {
        Some((timestamp, pid)) => (timestamp.to_string(), pid.parse().unwrap_or(0)),
        None => (stem.to_string(), 0),
    }
}

/// Read an artifact body, or `None` when it is not readable JSON within
/// [`MAX_ARTIFACT_BYTES`].
///
/// The scan's `symlink_metadata` is not atomic with this open, so the opened
/// handle is re-checked (a path swapped for a directory or a FIFO is refused)
/// and the open is non-blocking on Unix (a swapped FIFO cannot hang boot).
fn read_body(path: &Path) -> Option<serde_json::Value> {
    let file = open_read_only(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut reader = file.take(MAX_ARTIFACT_BYTES);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Open a crash artifact without blocking on a FIFO (Unix only; Windows has no
/// directory-resident FIFO to swap in).
#[cfg(unix)]
fn open_read_only(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_read_only(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// One sanitized field value: scrubbed, reduced to a single printable run,
/// capped, or `None` when nothing is left.
///
/// Two things matter here. The cut is at the first **control character**, not
/// just the first `\n`: a bare `\r`, an `ESC[2K`, a vertical tab or a
/// `U+2028` line separator erases and repaints a terminal or a `journalctl`
/// pane just as effectively as a newline, and `str::lines` splits on none of
/// them. A message that *starts* with one of those is dropped rather than
/// printed from the middle of an escape sequence. And scrubbing runs **before**
/// the cap: capping first can cut a credential in half and leave a fragment no
/// pattern recognises.
pub(super) fn clean(scrubber: &WireScrubber, value: &str) -> Option<String> {
    let scrubbed = scrubber.scrub_text(value);
    let line: String = scrubbed
        .trim_start()
        .chars()
        .take_while(|c| !is_line_breaker(*c))
        .collect();
    let line = line.trim_end();
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= MAX_MESSAGE_CHARS {
        return Some(line.to_string());
    }
    let mut capped: String = line.chars().take(MAX_MESSAGE_CHARS - 1).collect();
    capped.push('…');
    Some(capped)
}

/// Characters that end the printable run: C0/C1 controls (newline, carriage
/// return, ESC, vertical tab, `U+0085`) and the two Unicode line separators.
fn is_line_breaker(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}
