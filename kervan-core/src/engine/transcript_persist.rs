//! Persist compacted conversation history back to the session artifacts.
//!
//! Compaction rewrites the in-memory `Vec<Message>`; without rewriting the
//! append-only transcript and snapshot, a restart or transcript fallback would
//! resurrect every message the compaction removed (#1171).

use std::io;
use std::path::Path;

use serde_json::{json, Value};

mod micro_restore;

use crate::engine::query_engine::{estimate_tokens, QueryLoopConfig};
use crate::engine::session_persistence;
use crate::engine::transcript::{TranscriptEntry, TranscriptEntryType, TranscriptWriter};
use crate::models::message::{Message, MessageContent};

const SYSTEM_EVENT_MARKER: &str = "message";

/// Convert a message back into the transcript entry shape used by append.
pub fn entries_from_messages(messages: &[Message]) -> Vec<TranscriptEntry> {
    let mut entries = Vec::with_capacity(messages.len());
    for message in messages {
        let entry_type = match &message.content {
            MessageContent::User { .. } => TranscriptEntryType::UserMessage,
            MessageContent::Assistant { .. } => TranscriptEntryType::AssistantMessage,
            MessageContent::System { .. } => TranscriptEntryType::SystemEvent,
            MessageContent::Progress { .. } => continue,
        };
        let mut data = serde_json::to_value(message).unwrap_or(Value::Null);
        if matches!(entry_type, TranscriptEntryType::SystemEvent) {
            data = json!({ SYSTEM_EVENT_MARKER: data });
        }
        entries.push(TranscriptEntry {
            timestamp: message.timestamp.clone(),
            entry_type,
            data,
        });
    }
    entries
}

/// Decode a `SystemEvent` written by [`entries_from_messages`].
///
/// Legacy system-event rows (tool timing etc.) carry arbitrary `data` and are
/// intentionally ignored, preserving their previous behaviour.
pub fn message_from_system_event(entry: &TranscriptEntry) -> Option<Message> {
    if !matches!(entry.entry_type, TranscriptEntryType::SystemEvent) {
        return None;
    }
    let data = entry.data.get(SYSTEM_EVENT_MARKER)?.clone();
    serde_json::from_value(data).ok()
}

fn serialize_entries(entries: &[TranscriptEntry]) -> io::Result<String> {
    let mut content = String::new();
    for entry in entries {
        let line = serde_json::to_string(entry).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("transcript entry: {error}"),
            )
        })?;
        content.push_str(&line);
        content.push('\n');
    }
    Ok(content)
}

/// Atomically rewrite `<session_id>.jsonl` from `entries`.
///
/// Takes the persistence lock so a concurrent writer serializes cleanly with
/// the rename; returns the new transcript byte length.
pub fn rewrite_transcript_entries(
    sessions_dir: &Path,
    session_id: &str,
    entries: &[TranscriptEntry],
) -> io::Result<u64> {
    validate_artifacts_dir(sessions_dir)?;
    let path = session_persistence::session_artifact_path(sessions_dir, session_id, "jsonl")?;
    let content = serialize_entries(entries)?;
    let len = content.len() as u64;
    let _guard = session_persistence::persistence_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    session_persistence::atomic_write(&path, &content)?;
    Ok(len)
}

fn validate_artifacts_dir(sessions_dir: &Path) -> io::Result<()> {
    if sessions_dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no state root for session transcripts",
        ));
    }
    Ok(())
}

/// Rewrite the transcript (and, when present, the snapshot) after compaction.
///
/// Failure is logged but never fatal: the in-memory turn continues, and the
/// next compaction/turn-end persistence retries. A missing session id or state
/// root is a no-op for library callers without persistence.
pub async fn persist_compacted_transcript(
    session_id: Option<&str>,
    sessions_dir: Option<&Path>,
    messages: &[Message],
) {
    let Some(session_id) = session_id.filter(|id| !id.is_empty()) else {
        return;
    };
    let dir = match sessions_dir {
        Some(dir) => dir.to_path_buf(),
        None => match session_persistence::default_sessions_dir() {
            Some(dir) => dir,
            None => {
                crate::log_lifecycle!(
                    warn,
                    session_id = %session_id,
                    "[session-persist] cannot persist compacted transcript: no state root"
                );
                return;
            }
        },
    };
    if dir.as_os_str().is_empty() {
        return;
    }
    let sid = session_id.to_string();
    let mut messages_owned = messages.to_vec();
    let outcome = tokio::task::spawn_blocking(move || -> io::Result<PersistOutcome> {
        let existing = TranscriptWriter::load_from_dir(&sid, &dir).unwrap_or_default();
        micro_restore::restore_micro_compacted(&mut messages_owned, &existing);
        let entries = entries_from_messages(&messages_owned);
        let transcript_bytes = rewrite_transcript_entries(&dir, &sid, &entries)?;
        let snapshot_updated = update_snapshot_if_present(&dir, &sid, &messages_owned)?;
        Ok(PersistOutcome {
            transcript_bytes,
            messages: messages_owned.len(),
            snapshot_updated,
        })
    })
    .await;
    match outcome {
        Ok(Ok(outcome)) => {
            crate::log_lifecycle!(
                info,
                session_id = %session_id,
                messages = outcome.messages,
                transcript_bytes = outcome.transcript_bytes,
                snapshot_updated = outcome.snapshot_updated,
                "[session-persist] persisted compacted history"
            );
        }
        Ok(Err(error)) => {
            crate::log_lifecycle!(
                warn,
                session_id = %session_id,
                error = %error,
                "[session-persist] WARNING: failed to persist compacted transcript"
            );
        }
        Err(error) => {
            crate::log_lifecycle!(
                warn,
                session_id = %session_id,
                error = %error,
                "[session-persist] WARNING: compacted transcript write task aborted"
            );
        }
    }
}

struct PersistOutcome {
    transcript_bytes: u64,
    messages: usize,
    snapshot_updated: bool,
}

fn update_snapshot_if_present(
    sessions_dir: &Path,
    session_id: &str,
    messages: &[Message],
) -> io::Result<bool> {
    let snapshot_path =
        session_persistence::session_artifact_path(sessions_dir, session_id, "json")?;
    if !snapshot_path.exists() {
        return Ok(false);
    }
    let Some(mut state) = session_persistence::load_session_state(sessions_dir, session_id) else {
        return Ok(false);
    };
    if state.session_id != session_id {
        return Ok(false);
    }
    state.messages = messages.to_vec();
    session_persistence::persist_session_state(sessions_dir, &state)?;
    Ok(true)
}

/// Persist compacted history using a query-loop caller's session config.
pub async fn persist_for_config(config: &QueryLoopConfig, messages: &[Message]) {
    persist_compacted_transcript(
        config.session_id.as_deref(),
        config.sessions_dir.as_deref(),
        messages,
    )
    .await;
}

/// `session_memory_compact` with persistence, for the query loop budget path.
pub async fn session_memory_compact_and_persist(
    messages: &mut Vec<Message>,
    config: &QueryLoopConfig,
    over_budget: bool,
) -> bool {
    let Some(sm) = config.session_memory.as_ref() else {
        return false;
    };
    let summary = sm.get();
    if !crate::engine::compact::session_memory_compact_with_budget(messages, &summary, over_budget)
    {
        return false;
    }
    persist_compacted_transcript(
        config.session_id.as_deref(),
        config.sessions_dir.as_deref(),
        messages,
    )
    .await;
    true
}

/// `reactive_compact` + session-memory rebase, then persist the result. Only
/// rewrites artifacts when the compaction actually dropped messages.
pub async fn apply_reactive_compact_and_persist(
    messages: &mut Vec<Message>,
    config: &QueryLoopConfig,
) -> bool {
    let before = estimate_tokens(messages);
    crate::engine::compact::reactive_compact(messages, None);
    if estimate_tokens(messages) >= before {
        return false;
    }
    if let Some(ref sm) = config.session_memory {
        sm.rebase(messages.len());
    }
    persist_compacted_transcript(
        config.session_id.as_deref(),
        config.sessions_dir.as_deref(),
        messages,
    )
    .await;
    true
}
