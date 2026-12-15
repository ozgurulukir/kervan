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

use crate::engine::session_persistence;
use crate::engine::session_transcript_shrink::compact_messages_for_budget;
use crate::engine::transcript::{rebuild_messages_from_transcript, TranscriptWriter};
use crate::engine::transcript_persist;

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

struct SessionBound {
    bytes_before: u64,
    bytes_after: u64,
    dropped: usize,
    truncated: usize,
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

/// Compact every live session whose transcript or snapshot exceeds
/// `max_bytes`. `skip_ids` are active/busy live sessions that must not be
/// rewritten concurrently with a turn.
pub fn bound_live_transcripts(
    sessions_dir: &Path,
    max_bytes: u64,
    skip_ids: &HashSet<String>,
) -> io::Result<TranscriptBoundOutcome> {
    let mut outcome = TranscriptBoundOutcome::default();
    if sessions_dir.as_os_str().is_empty() {
        return Ok(outcome);
    }
    let max_bytes = normalize_transcript_max_bytes(max_bytes);
    let mut candidates = BTreeSet::new();
    for entry in fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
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
    for id in candidates {
        if skip_ids.contains(&id) {
            outcome.skipped_live += 1;
            continue;
        }
        match bound_one(sessions_dir, &id, max_bytes) {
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

fn bound_one(sessions_dir: &Path, id: &str, max_bytes: u64) -> io::Result<Option<SessionBound>> {
    let transcript_path = session_persistence::session_artifact_path(sessions_dir, id, "jsonl")?;
    let snapshot_path = session_persistence::session_artifact_path(sessions_dir, id, "json")?;
    let Some(transcript_before) = regular_file_len(&transcript_path)? else {
        return Ok(None);
    };
    let Some(snapshot_before) = regular_file_len(&snapshot_path)? else {
        return Ok(None);
    };
    if transcript_before <= max_bytes && snapshot_before <= max_bytes {
        return Ok(None);
    }
    let transcript_exists = transcript_before > 0 || transcript_path.exists();
    let snapshot = session_persistence::load_session_state(sessions_dir, id);
    let source_messages = match snapshot {
        Some(ref state) => state.messages.clone(),
        None => {
            let entries = TranscriptWriter::load_from_dir(id, sessions_dir)?;
            rebuild_messages_from_transcript(&entries)
        }
    };
    let target_bytes = (max_bytes / 2).max(64 * 1024) as usize;
    let single_cap = ((max_bytes / 4) as usize).clamp(64 * 1024, MAX_SINGLE_MESSAGE_BYTES);
    let (compacted, dropped, truncated) =
        compact_messages_for_budget(&source_messages, target_bytes, single_cap);
    if transcript_exists {
        let entries = transcript_persist::entries_from_messages(&compacted);
        transcript_persist::rewrite_transcript_entries(sessions_dir, id, &entries)?;
    }
    if let Some(mut state) = snapshot {
        state.messages = compacted;
        session_persistence::persist_session_state(sessions_dir, &state)?;
    }
    let bytes_after = regular_file_len(&transcript_path)?.unwrap_or(0)
        + regular_file_len(&snapshot_path)?.unwrap_or(0);
    Ok(Some(SessionBound {
        bytes_before: transcript_before + snapshot_before,
        bytes_after,
        dropped,
        truncated,
    }))
}
