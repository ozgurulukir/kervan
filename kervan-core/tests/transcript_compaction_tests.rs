//! Regression tests for #1171: compaction persistence and live-transcript bounds.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use kervan_core::engine::query_engine::estimate_tokens;
use kervan_core::engine::session_maintenance::{prune_once, PrunePolicy};
use kervan_core::engine::session_persistence::{
    load_session_state, persist_session_state, PersistedSession, SessionType,
    CURRENT_SCHEMA_VERSION,
};
use kervan_core::engine::session_transcript_maintenance::{
    bound_live_transcripts, MIN_TRANSCRIPT_MAX_BYTES,
};
use kervan_core::engine::session_transcript_shrink::compact_messages_for_budget;
use kervan_core::engine::shared_session::SessionRegistry;
use kervan_core::engine::transcript::{rebuild_messages_from_transcript, TranscriptWriter};
use kervan_core::engine::transcript_persist;
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
};
use serde_json::Value;
use tracing_subscriber::layer::SubscriberExt;

fn user_message(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assistant_message(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                stop_reason: Some("end_turn".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn huge_history() -> Vec<Message> {
    vec![
        user_message("old request"),
        assistant_message("old reply"),
        user_message(&"x".repeat(1_500_000)),
        assistant_message("recent reply"),
        user_message("current prompt"),
    ]
}

fn persist_snapshot(dir: &Path, id: &str, messages: &[Message]) {
    let now = chrono::Utc::now().to_rfc3339();
    persist_session_state(
        dir,
        &PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: id.to_string(),
            cwd: "/tmp/ws".to_string(),
            model: "test-model".to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: messages.to_vec(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();
}

fn transcript_bytes(messages: &[Message]) -> String {
    let mut content = String::new();
    for entry in transcript_persist::entries_from_messages(messages) {
        content.push_str(&serde_json::to_string(&entry).unwrap());
        content.push('\n');
    }
    content
}

fn write_transcript(dir: &Path, id: &str, messages: &[Message]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(format!("{id}.jsonl")), transcript_bytes(messages)).unwrap();
}

#[derive(Clone, Default)]
struct SharedBufWriter(Arc<Mutex<Vec<u8>>>);

impl SharedBufWriter {
    fn take_string(&self) -> String {
        let mut bytes = self.0.lock().unwrap();
        String::from_utf8(std::mem::take(&mut bytes)).unwrap()
    }
}

impl Write for SharedBufWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBufWriter {
    type Writer = SharedBufWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn compact_then_persist_then_reload_bounds_a_huge_single_message() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sessions");
    let id = "huge-1";
    let messages = huge_history();
    let tokens_before = estimate_tokens(&messages);
    persist_snapshot(&dir, id, &messages);
    write_transcript(&dir, id, &messages);
    // A query loop opens its writer before mid-loop compaction; appends after
    // the rewrite must reach the new file rather than an unlinked inode.
    let mut writer = TranscriptWriter::open_in_dir(id, &dir).await.unwrap();
    let original_bytes = std::fs::metadata(dir.join(format!("{id}.jsonl")))
        .unwrap()
        .len();
    assert!(original_bytes > 1_500_000);

    let (compacted, dropped, truncated) =
        compact_messages_for_budget(&messages, 512 * 1024, 256 * 1024);
    assert!(
        dropped > 0 || truncated > 0,
        "compaction must shrink history"
    );
    assert!(
        estimate_tokens(&compacted) < tokens_before,
        "compacted history must estimate below the pre-compact history"
    );

    transcript_persist::persist_compacted_transcript(Some(id), Some(&dir), &compacted).await;

    let transcript_after = std::fs::metadata(dir.join(format!("{id}.jsonl")))
        .unwrap()
        .len();
    assert!(
        transcript_after < original_bytes,
        "persisted transcript must shrink: {transcript_after} vs {original_bytes}"
    );
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    let reloaded = rebuild_messages_from_transcript(&entries);
    assert!(
        estimate_tokens(&reloaded) < tokens_before,
        "transcript reload must not resurrect the pre-compaction history"
    );
    let snapshot = load_session_state(&dir, id).unwrap();
    assert!(
        estimate_tokens(&snapshot.messages) < tokens_before,
        "snapshot reload must not resurrect the pre-compaction history"
    );
    assert_eq!(snapshot.messages.len(), compacted.len());
    let raw = std::fs::read_to_string(dir.join(format!("{id}.jsonl"))).unwrap();
    assert!(
        raw.contains("Transcript compacted") || raw.contains("oversized"),
        "compaction must leave an explicit boundary/truncation marker"
    );
    let after_entry = transcript_persist::entries_from_messages(&[user_message("after rewrite")]);
    writer.append(&after_entry[0]).await.unwrap();
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    assert!(
        entries
            .last()
            .is_some_and(|entry| serde_json::to_string(&entry.data)
                .unwrap_or_default()
                .contains("after rewrite")),
        "append after atomic rewrite must land in the rewritten transcript"
    );
}

#[test]
fn size_based_bound_compacts_oversized_live_artifacts_and_respects_skip_set() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sessions");
    let id = "big-1";
    let messages = huge_history();
    let tokens_before = estimate_tokens(&messages);
    persist_snapshot(&dir, id, &messages);
    write_transcript(&dir, id, &messages);
    let transcript = dir.join(format!("{id}.jsonl"));
    let snapshot = dir.join(format!("{id}.json"));
    let before_transcript = std::fs::metadata(&transcript).unwrap().len();
    let before_snapshot = std::fs::metadata(&snapshot).unwrap().len();

    let skipped: HashSet<String> = [id.to_string()].into_iter().collect();
    let skipped_outcome = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &skipped).unwrap();
    assert_eq!(skipped_outcome.compacted_sessions, 0);
    assert_eq!(skipped_outcome.skipped_live, 1);
    assert_eq!(
        std::fs::metadata(&transcript).unwrap().len(),
        before_transcript
    );

    let outcome = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(outcome.compacted_sessions, 1);
    assert_eq!(outcome.skipped_live, 0);
    assert!(outcome.bytes_after < outcome.bytes_before);
    assert!(outcome.bytes_reclaimed() > 0);
    let after_transcript = std::fs::metadata(&transcript).unwrap().len();
    let after_snapshot = std::fs::metadata(&snapshot).unwrap().len();
    assert!(after_transcript < before_transcript);
    assert!(after_snapshot < before_snapshot);
    assert!(
        (before_transcript + before_snapshot) - (after_transcript + after_snapshot) > 1_000_000
    );

    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    let reloaded = rebuild_messages_from_transcript(&entries);
    assert!(estimate_tokens(&reloaded) < tokens_before);
    let state = load_session_state(&dir, id).unwrap();
    assert!(estimate_tokens(&state.messages) < tokens_before);
}

#[tokio::test]
async fn prune_pass_compacts_oversized_transcript_and_logs_counts_and_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sessions");
    let id = "live-big";
    let messages = huge_history();
    persist_snapshot(&dir, id, &messages);
    write_transcript(&dir, id, &messages);
    let before = std::fs::metadata(dir.join(format!("{id}.jsonl")))
        .unwrap()
        .len();
    let registry = SessionRegistry::with_persistence_dir(dir.clone());
    let writer = SharedBufWriter::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("info"))
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .flatten_event(true)
                .with_writer(writer.clone()),
        );
    let guard = tracing::subscriber::set_default(subscriber);
    let policy = PrunePolicy::with_transcript_limit(7, 6, 30, MIN_TRANSCRIPT_MAX_BYTES);
    let pruned = prune_once(&registry, &policy).await;
    drop(guard);

    assert!(pruned.is_empty(), "no session row is old enough to archive");
    let after = std::fs::metadata(dir.join(format!("{id}.jsonl")))
        .unwrap()
        .len();
    assert!(
        after < before,
        "maintenance pass must compact the transcript"
    );
    let output = writer.take_string();
    let summary = output
        .lines()
        .find_map(|line| {
            let value: Value = serde_json::from_str(line).ok()?;
            (value["message"].as_str() == Some("[session-maintenance] prune pass complete"))
                .then_some(value)
        })
        .unwrap_or_else(|| panic!("missing prune pass summary in logs: {output}"));
    assert_eq!(summary["kind"], "lifecycle");
    assert_eq!(summary["pruned"], 0);
    assert_eq!(summary["compacted_sessions"], 1);
    assert!(
        summary["transcript_bytes_reclaimed"].as_u64().unwrap() > 0,
        "summary must report reclaimed bytes: {summary}"
    );
}
