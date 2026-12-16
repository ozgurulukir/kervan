//! Size-based live-transcript maintenance (#1171).
//!
//! Age-based retention only archives idle sessions; a long-running session's
//! `.jsonl` transcript (and its `.json` snapshot) could grow without bound.
//! This pass compacts live artifacts above `session_transcript_max_bytes` to a
//! bounded tail, keeping a `CompactBoundary` marker for anything omitted or
//! truncated instead of silently discarding it. Active sessions are skipped by
//! `prune_once`; giant single-line messages are truncated or replaced with a
//! marker so one message cannot defeat the bound.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

mod bound;

use bound::bound_one;

use crate::engine::session_persistence;

/// Documented default for `session_transcript_max_bytes` (16 MiB).
pub const DEFAULT_TRANSCRIPT_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Lower clamp: smaller limits would rewrite transcripts on every pass.
pub const MIN_TRANSCRIPT_MAX_BYTES: u64 = 1024 * 1024;
/// Upper clamp (1 GiB) so an absurd value cannot disable the bound entirely.
pub const MAX_TRANSCRIPT_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// Per-message cap applied when a transcript is rewritten. A single huge line
/// is truncated/shrunk even when the file total is still within bounds.
const MAX_SINGLE_MESSAGE_BYTES: usize = 512 * 1024;

/// Normalize a configured byte limit: `0` degrades to the default; values are
/// clamped to the documented range.
pub fn normalize_transcript_max_bytes(raw: u64) -> u64 {
    if raw == 0 {
        DEFAULT_TRANSCRIPT_MAX_BYTES
    } else {
        raw.clamp(MIN_TRANSCRIPT_MAX_BYTES, MAX_TRANSCRIPT_MAX_BYTES)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptBoundOutcome {
    pub compacted_sessions: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub dropped_messages: usize,
    pub truncated_messages: usize,
    pub skipped_live: usize,
}

impl TranscriptBoundOutcome {
    pub fn bytes_reclaimed(&self) -> u64 {
        self.bytes_before.saturating_sub(self.bytes_after)
    }
}

/// Candidate session id for a live artifact filename (`<id>.jsonl`, the
/// snapshot `<id>.json`, memory/baseline files). `registry.json` is not a
/// session.
fn artifact_session_id(name: &str) -> Option<&str> {
    if name == "registry.json" {
        return None;
    }
    for suffix in [".baseline.json", ".memory.md", ".jsonl", ".json"] {
        if let Some(id) = name.strip_suffix(suffix) {
            if session_persistence::is_valid_session_id(id) {
                return Some(id);
            }
        }
    }
    None
}

fn is_size_tracked_name(name: &str) -> bool {
    name != "registry.json"
        && !name.ends_with(".baseline.json")
        && (name.ends_with(".jsonl") || name.ends_with(".json"))
}

fn regular_file_len(path: &Path) -> io::Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(None),
        Ok(meta) if meta.is_file() => Ok(Some(meta.len())),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(0)),
        Err(error) => Err(error),
    }
}

/// Sum live artifact bytes per session id, for retention journaling.
pub fn measure_session_footprint(sessions_dir: &Path) -> HashMap<String, u64> {
    let mut sizes = HashMap::new();
    let Ok(entries) = fs::read_dir(sessions_dir) else {
        return sizes;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(id) = artifact_session_id(name) else {
            continue;
        };
        if let Ok(meta) = entry.metadata() {
            *sizes.entry(id.to_string()).or_insert(0) += meta.len();
        }
    }
    sizes
}

/// Session ids with any live `.jsonl`/`.json` artifact larger than `max_bytes`.
pub fn oversized_session_ids(sessions_dir: &Path, max_bytes: u64) -> io::Result<BTreeSet<String>> {
    let max_bytes = normalize_transcript_max_bytes(max_bytes);
    let mut candidates = BTreeSet::new();
    if sessions_dir.as_os_str().is_empty() {
        return Ok(candidates);
    }
    for entry in fs::read_dir(sessions_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_size_tracked_name(name) {
            continue;
        }
        let Some(id) = artifact_session_id(name) else {
            continue;
        };
        if entry.metadata()?.len() > max_bytes {
            candidates.insert(id.to_string());
        }
    }
    Ok(candidates)
}

/// Compact every live session whose transcript or snapshot exceeds
/// `max_bytes`. `skip_ids` are active/busy live sessions that must not be
/// rewritten concurrently with a turn.
pub fn bound_live_transcripts(
    sessions_dir: &Path,
    max_bytes: u64,
    skip_ids: &HashSet<String>,
) -> io::Result<TranscriptBoundOutcome> {
    let max_bytes = normalize_transcript_max_bytes(max_bytes);
    if sessions_dir.as_os_str().is_empty() {
        return Ok(TranscriptBoundOutcome::default());
    }
    let candidates = oversized_session_ids(sessions_dir, max_bytes)?;
    bound_live_transcripts_for(sessions_dir, max_bytes, &candidates, skip_ids)
}

/// As [`bound_live_transcripts`], restricted to an already-scanned candidate
/// set so the retention pass only rewrites sessions it reserved/was allowed to
/// touch.
pub fn bound_live_transcripts_for(
    sessions_dir: &Path,
    max_bytes: u64,
    candidates: &BTreeSet<String>,
    skip_ids: &HashSet<String>,
) -> io::Result<TranscriptBoundOutcome> {
    let mut outcome = TranscriptBoundOutcome::default();
    if sessions_dir.as_os_str().is_empty() {
        return Ok(outcome);
    }
    let max_bytes = normalize_transcript_max_bytes(max_bytes);
    for id in candidates {
        if skip_ids.contains(id) {
            outcome.skipped_live += 1;
            continue;
        }
        match bound_one(sessions_dir, id, max_bytes) {
            Ok(Some(bound)) => {
                outcome.compacted_sessions += 1;
                outcome.bytes_before += bound.bytes_before;
                outcome.bytes_after += bound.bytes_after;
                outcome.dropped_messages += bound.dropped;
                outcome.truncated_messages += bound.truncated;
                crate::log_lifecycle!(
                    info,
                    session_id = %id,
                    bytes_before = bound.bytes_before,
                    bytes_after = bound.bytes_after,
                    dropped_messages = bound.dropped,
                    truncated_messages = bound.truncated,
                    "[session-maintenance] compacted oversized session transcript"
                );
            }
            Ok(None) => {}
            Err(error) => {
                crate::log_lifecycle!(
                    warn,
                    session_id = %id,
                    error = %error,
                    "[session-maintenance] WARNING: could not compact session transcript"
                );
            }
        }
    }
    Ok(outcome)
}
