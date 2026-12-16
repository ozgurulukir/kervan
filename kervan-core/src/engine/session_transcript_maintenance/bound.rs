//! Single-session transcript/snapshot compaction and repair.

use std::fs;
use std::io;
use std::path::Path;

use super::{regular_file_len, MAX_SINGLE_MESSAGE_BYTES};
use crate::engine::session_persistence;
use crate::engine::session_transcript_shrink::compact_messages_for_budget;
use crate::engine::transcript::{
    rebuild_messages_from_transcript, TranscriptEntry, TranscriptWriter,
};
use crate::engine::transcript_persist;
use crate::models::message::Message;

pub(super) struct SessionBound {
    pub(super) bytes_before: u64,
    pub(super) bytes_after: u64,
    pub(super) dropped: usize,
    pub(super) truncated: usize,
}

pub(super) fn bound_one(
    sessions_dir: &Path,
    id: &str,
    max_bytes: u64,
) -> io::Result<Option<SessionBound>> {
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
    let snapshot_present = snapshot_before > 0 || snapshot_path.exists();
    let snapshot = session_persistence::load_session_state(sessions_dir, id);
    let corrupt_snapshot = snapshot_present && snapshot.is_none();
    let transcript_newer =
        transcript_exists && snapshot.is_some() && is_newer(&transcript_path, &snapshot_path);
    let use_transcript = transcript_exists && (snapshot.is_none() || transcript_newer);
    let current_entries = if transcript_exists {
        match TranscriptWriter::load_from_dir(id, sessions_dir) {
            Ok(entries) => Some(entries),
            Err(error) if snapshot.is_some() => {
                // A torn/unreadable transcript is repairable from the snapshot;
                // without one, leave it for a later pass instead of emptying it.
                let _ = error;
                None
            }
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let source_messages = if use_transcript && current_entries.is_some() {
        rebuild_messages_from_transcript(current_entries.as_deref().unwrap_or(&[]))
    } else if let Some(ref state) = snapshot {
        state.messages.clone()
    } else {
        Vec::new()
    };
    let target_bytes = (max_bytes / 2).max(64 * 1024) as usize;
    let single_cap = ((max_bytes / 4) as usize).clamp(64 * 1024, MAX_SINGLE_MESSAGE_BYTES);
    let (compacted, dropped, truncated) =
        compact_messages_for_budget(&source_messages, target_bytes, single_cap);
    // A stale oversized transcript must be repaired even when the newer
    // snapshot already holds the compacted messages, but an identical rewrite
    // is skipped so an unshrinkable tool unit cannot churn every pass.
    let target_entries =
        transcript_exists.then(|| transcript_persist::entries_from_messages(&compacted));
    let transcript_changed = match (&current_entries, &target_entries) {
        (Some(existing), Some(target)) => !entries_equal(existing, target),
        (None, Some(_)) if transcript_exists => true,
        _ => false,
    };
    let snapshot_rewritten = if corrupt_snapshot {
        repair_corrupt_snapshot(sessions_dir, id, &compacted)?
    } else if let Some(mut state) = snapshot {
        if !messages_equal(&state.messages, &compacted) {
            state.messages = compacted.clone();
            session_persistence::persist_session_state(sessions_dir, &state)?;
            true
        } else {
            false
        }
    } else {
        false
    };
    if transcript_changed {
        if let Some(entries) = &target_entries {
            transcript_persist::rewrite_transcript_entries(sessions_dir, id, entries)?;
        }
    }
    if !transcript_changed && !snapshot_rewritten {
        return Ok(None);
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

/// A regenerated compaction boundary only differs in its identity fields;
/// comparing those would rewrite unchanged sessions on every retention pass.
fn is_compact_boundary(value: &serde_json::Value) -> bool {
    value.get("type").and_then(|v| v.as_str()) == Some("system")
        && value.get("subtype").and_then(|v| v.as_str()) == Some("CompactBoundary")
}

fn strip_boundary_identity(value: &mut serde_json::Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("uuid");
        object.remove("timestamp");
    }
}

fn messages_equal(left: &[Message], right: &[Message]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let (Ok(mut left), Ok(mut right)) = (serde_json::to_value(left), serde_json::to_value(right))
    else {
        return false;
    };
    if let (Some(left), Some(right)) = (left.as_array_mut(), right.as_array_mut()) {
        for (left, right) in left.iter_mut().zip(right.iter_mut()) {
            if is_compact_boundary(left) && is_compact_boundary(right) {
                strip_boundary_identity(left);
                strip_boundary_identity(right);
            }
        }
    }
    left == right
}

fn entries_equal(left: &[TranscriptEntry], right: &[TranscriptEntry]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            if left.entry_type != right.entry_type {
                return false;
            }
            let (Some(left_message), Some(right_message)) =
                (left.data.get("message"), right.data.get("message"))
            else {
                return left == right;
            };
            if !is_compact_boundary(left_message) || !is_compact_boundary(right_message) {
                return left == right;
            }
            let mut left_data = left.data.clone();
            let mut right_data = right.data.clone();
            if let (Some(left), Some(right)) =
                (left_data.get_mut("message"), right_data.get_mut("message"))
            {
                strip_boundary_identity(left);
                strip_boundary_identity(right);
            }
            left_data == right_data
        })
}

fn is_newer(candidate: &Path, baseline: &Path) -> bool {
    let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified());
    match (modified(candidate), modified(baseline)) {
        (Ok(candidate), Ok(baseline)) => candidate > baseline,
        _ => false,
    }
}

/// Rebuild a corrupt snapshot from the compacted transcript messages when the
/// registry still knows the session, otherwise remove it so the same corrupt
/// file is not selected on every pass.
fn repair_corrupt_snapshot(
    sessions_dir: &Path,
    id: &str,
    compacted: &[crate::models::message::Message],
) -> io::Result<bool> {
    let registry = session_persistence::load_registry(sessions_dir);
    if let Some(entry) = registry
        .sessions
        .iter()
        .find(|entry| entry.session_id == id)
    {
        let state = session_persistence::PersistedSession {
            schema_version: session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: id.to_string(),
            cwd: entry.cwd.clone(),
            model: String::new(),
            created_at: entry.created_at.clone(),
            last_active: entry.last_active.clone(),
            messages: compacted.to_vec(),
            memory_summary: None,
            session_type: entry.session_type,
            parent_id: entry.parent_id.clone(),
        };
        session_persistence::persist_session_state(sessions_dir, &state)?;
        return Ok(true);
    }
    let snapshot_path = session_persistence::session_artifact_path(sessions_dir, id, "json")?;
    match fs::remove_file(&snapshot_path) {
        Ok(()) => {
            crate::log_lifecycle!(
                warn,
                session_id = %id,
                "[session-maintenance] removed corrupt session snapshot without registry entry"
            );
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
