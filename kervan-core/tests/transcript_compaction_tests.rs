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
    let dir = temp.path().canonicalize().unwrap().join("sessions");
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
    let dir = temp.path().canonicalize().unwrap().join("sessions");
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
    let dir = temp.path().canonicalize().unwrap().join("sessions");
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

fn assistant_with_tool_use(id: &str, text: &str, input: Value) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![
                    ContentBlock::Text {
                        text: text.to_string(),
                    },
                    ContentBlock::ToolUse {
                        id: id.to_string(),
                        name: "Bash".to_string(),
                        input,
                    },
                ],
                stop_reason: Some("tool_use".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn user_tool_result(id: &str, content: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(vec![serde_json::json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": content,
                    "is_error": false,
                })]),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assert_no_orphan_tool_results(messages: &[Message]) {
    let mut use_ids = HashSet::new();
    for message in messages {
        if let MessageContent::Assistant { message, .. } = &message.content {
            for block in &message.content {
                if let ContentBlock::ToolUse { id, .. } = block {
                    use_ids.insert(id.clone());
                }
            }
        }
    }
    for message in messages {
        let MessageContent::User { message, .. } = &message.content else {
            continue;
        };
        let Value::Array(blocks) = &message.content else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                let id = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .expect("tool_result id");
                assert!(
                    use_ids.contains(id),
                    "orphan tool_result {id} survived shrinking"
                );
            }
        }
    }
}

#[test]
fn shrink_keeps_tool_use_and_tool_result_in_the_same_retained_unit() {
    let old = user_message(&"o".repeat(8_000));
    let tool_use =
        assistant_with_tool_use("tu-kept", "calling bash", serde_json::json!({"cmd": "ls"}));
    let result = user_tool_result("tu-kept", &"y".repeat(3_000));
    let (out, dropped, _) = compact_messages_for_budget(&[old, tool_use, result], 2_048, 1_024);
    assert!(dropped > 0, "the old message must be dropped");
    assert_no_orphan_tool_results(&out);
    let json = serde_json::to_string(&out).unwrap();
    assert!(json.contains("tu-kept"));
    assert!(json.contains("calling bash"));
}

#[test]
fn shrink_keeps_oversized_tool_use_payload_ids_instead_of_marker_replacement() {
    let mut input = serde_json::Map::new();
    for i in 0..200 {
        input.insert(format!("arg{i}"), Value::String("v".repeat(200)));
    }
    let big = assistant_with_tool_use("tu-big", &"x".repeat(200), Value::Object(input));
    let (out, _, truncated) = compact_messages_for_budget(&[big], 16_384, 1_000);
    assert_eq!(
        truncated, 0,
        "an unchanged oversized tool message is not counted as truncated"
    );
    assert_no_orphan_tool_results(&out);
    let json = serde_json::to_string(&out).unwrap();
    assert!(json.contains("tu-big"), "tool_use id must survive: {json}");
    assert!(
        !json.contains("replaced an oversized"),
        "tool-bearing message must not be replaced by a marker"
    );
    assert!(
        !json.contains("Transcript compacted"),
        "no boundary is emitted when nothing changed"
    );
}

#[test]
fn shrink_truncates_long_tool_use_payload_strings_and_counts_change() {
    let big = assistant_with_tool_use(
        "tu-long",
        "short",
        serde_json::json!({"arg": "v".repeat(2_000)}),
    );
    let (out, dropped, truncated) = compact_messages_for_budget(&[big], 16_384, 1_000);
    assert_eq!(dropped, 0);
    assert_eq!(truncated, 1);
    assert_no_orphan_tool_results(&out);
    let json = serde_json::to_string(&out).unwrap();
    assert!(json.contains("tu-long"), "tool_use id must survive: {json}");
    assert!(json.contains("bytes omitted by session maintenance"));
}

#[test]
fn shrink_strips_preexisting_orphan_tool_results() {
    let messages = vec![
        user_message("old"),
        assistant_message("reply"),
        user_tool_result("missing-tool", "orphan output"),
    ];
    let (out, _, _) = compact_messages_for_budget(&messages, 2_048, 1_024);
    assert_no_orphan_tool_results(&out);
    let json = serde_json::to_string(&out).unwrap();
    assert!(!json.contains("missing-tool"));
    assert!(!json.contains("orphan output"));
}

fn set_modified(path: &Path, modified: std::time::SystemTime) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

#[test]
fn bound_prefers_a_newer_transcript_over_a_stale_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "stale-snapshot";
    let old_messages = vec![
        user_message("old"),
        assistant_message(&"o".repeat(1_200_000)),
        user_message("older tail"),
    ];
    persist_snapshot(&dir, id, &old_messages);
    let mut newer = old_messages;
    newer.push(user_message("NEWEST TAIL"));
    write_transcript(&dir, id, &newer);
    let now = std::time::SystemTime::now();
    set_modified(
        &dir.join(format!("{id}.json")),
        now - std::time::Duration::from_secs(60),
    );
    set_modified(&dir.join(format!("{id}.jsonl")), now);

    let outcome = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(outcome.compacted_sessions, 1);
    let snapshot = load_session_state(&dir, id).unwrap();
    let snapshot_json = serde_json::to_string(&snapshot.messages).unwrap();
    assert!(
        snapshot_json.contains("NEWEST TAIL"),
        "snapshot update must keep the newer transcript tail"
    );
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    let reloaded = rebuild_messages_from_transcript(&entries);
    assert!(serde_json::to_string(&reloaded)
        .unwrap()
        .contains("NEWEST TAIL"));
}

#[test]
fn bound_repairs_corrupt_snapshot_once_and_removes_untracked_corruption() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "corrupt-tracked";
    let messages = huge_history();
    persist_snapshot(&dir, id, &messages);
    write_transcript(&dir, id, &messages);
    std::fs::write(dir.join(format!("{id}.json")), "not json ".repeat(200_000)).unwrap();
    let first = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(first.compacted_sessions, 1);
    let repaired = load_session_state(&dir, id).expect("corrupt snapshot must be repaired");
    assert!(!repaired.messages.is_empty());
    let second = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(second.compacted_sessions, 0, "repair must not churn");

    let temp2 = tempfile::tempdir().unwrap();
    let dir2 = temp2.path().canonicalize().unwrap().join("sessions");
    let id2 = "corrupt-untracked";
    std::fs::create_dir_all(&dir2).unwrap();
    std::fs::write(dir2.join(format!("{id2}.json")), "bad ".repeat(400_000)).unwrap();
    let removed = bound_live_transcripts(&dir2, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(removed.compacted_sessions, 1);
    assert!(!dir2.join(format!("{id2}.json")).exists());
    let again = bound_live_transcripts(&dir2, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(again.compacted_sessions, 0);
}

#[test]
fn bound_live_transcripts_for_only_touches_listed_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let candidate = "candidate-1";
    let other = "other-1";
    let messages = huge_history();
    persist_snapshot(&dir, candidate, &messages);
    write_transcript(&dir, candidate, &messages);
    persist_snapshot(&dir, other, &messages);
    write_transcript(&dir, other, &messages);
    let other_before = std::fs::metadata(dir.join(format!("{other}.jsonl")))
        .unwrap()
        .len();
    let candidates: std::collections::BTreeSet<String> =
        [candidate.to_string()].into_iter().collect();
    let outcome = kervan_core::engine::session_transcript_maintenance::bound_live_transcripts_for(
        &dir,
        MIN_TRANSCRIPT_MAX_BYTES,
        &candidates,
        &HashSet::new(),
    )
    .unwrap();
    assert_eq!(outcome.compacted_sessions, 1);
    assert!(
        std::fs::metadata(dir.join(format!("{candidate}.jsonl")))
            .unwrap()
            .len()
            < other_before
    );
    assert_eq!(
        std::fs::metadata(dir.join(format!("{other}.jsonl")))
            .unwrap()
            .len(),
        other_before,
        "non-candidate live sessions must not be rewritten"
    );
}

#[test]
fn bound_rewrites_stale_oversized_transcript_when_newer_snapshot_already_fits() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "crash-between-writes";
    let messages = huge_history();
    let (compacted, dropped, truncated) =
        compact_messages_for_budget(&messages, 512 * 1024, 256 * 1024);
    assert!(dropped > 0 || truncated > 0);
    write_transcript(&dir, id, &messages);
    persist_snapshot(&dir, id, &compacted);
    let transcript = dir.join(format!("{id}.jsonl"));
    let snapshot = dir.join(format!("{id}.json"));
    let before = std::fs::metadata(&transcript).unwrap().len();
    assert!(before > MIN_TRANSCRIPT_MAX_BYTES);
    assert!(std::fs::metadata(&snapshot).unwrap().len() < MIN_TRANSCRIPT_MAX_BYTES);
    let now = std::time::SystemTime::now();
    set_modified(&snapshot, now);
    set_modified(&transcript, now - std::time::Duration::from_secs(60));

    let outcome = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(outcome.compacted_sessions, 1);
    assert!(outcome.bytes_after < outcome.bytes_before);
    let after = std::fs::metadata(&transcript).unwrap().len();
    assert!(
        after < before && after < MIN_TRANSCRIPT_MAX_BYTES,
        "stale oversized transcript must be rewritten from the compacted snapshot"
    );
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    let reloaded = rebuild_messages_from_transcript(&entries);
    let json = serde_json::to_string(&reloaded).unwrap();
    assert!(json.contains("recent reply"));
    assert!(!json.contains(&"x".repeat(1_000_000)));

    let second = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(second.compacted_sessions, 0, "repair must not churn");
}

#[tokio::test]
async fn micro_compacted_tool_result_is_restored_from_user_message_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "micro-user-restore";
    let full_result = user_tool_result("tu-user", "FULL USER TOOL OUTPUT");
    persist_snapshot(&dir, id, std::slice::from_ref(&full_result));
    transcript_persist::persist_compacted_transcript(
        Some(id),
        Some(&dir),
        std::slice::from_ref(&full_result),
    )
    .await;
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    assert!(
        entries.iter().all(|entry| {
            entry.entry_type != kervan_core::engine::transcript::TranscriptEntryType::ToolResult
        }),
        "rewritten transcript stores the user tool result as a UserMessage entry"
    );

    let placeholder = user_tool_result(
        "tu-user",
        "[Old tool result cleared — Bash output, originally 9000 chars]",
    );
    persist_snapshot(&dir, id, std::slice::from_ref(&placeholder));
    transcript_persist::persist_compacted_transcript(
        Some(id),
        Some(&dir),
        std::slice::from_ref(&placeholder),
    )
    .await;

    let raw = std::fs::read_to_string(dir.join(format!("{id}.jsonl"))).unwrap();
    assert!(
        raw.contains("FULL USER TOOL OUTPUT"),
        "restore must read tool_result blocks from UserMessage entries"
    );
    assert!(!raw.contains("[Old tool result cleared"));
    let snapshot = load_session_state(&dir, id).unwrap();
    let snapshot_json = serde_json::to_string(&snapshot.messages).unwrap();
    assert!(snapshot_json.contains("FULL USER TOOL OUTPUT"));
    assert!(!snapshot_json.contains("[Old tool result cleared"));
}

#[tokio::test]
async fn micro_compacted_placeholders_are_restored_from_the_previous_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "micro-restore";
    let full_assistant = assistant_with_tool_use(
        "tu-fill",
        "FULL ASSISTANT TEXT",
        serde_json::json!({"cmd": "full"}),
    );
    let mut assistant_placeholder = full_assistant.clone();
    if let MessageContent::Assistant { message, .. } = &mut assistant_placeholder.content {
        if let ContentBlock::Text { text } = &mut message.content[0] {
            *text = "[Old assistant message cleared — originally 9000 chars]".to_string();
        }
    }
    let result_placeholder = user_tool_result(
        "tu-fill",
        "[Old tool result cleared — Bash output, originally 9000 chars]",
    );
    let messages = vec![
        assistant_placeholder.clone(),
        result_placeholder.clone(),
        user_message("latest prompt"),
    ];
    {
        let mut writer = TranscriptWriter::open_in_dir(id, &dir).await.unwrap();
        for entry in transcript_persist::entries_from_messages(&[full_assistant]) {
            writer.append(&entry).await.unwrap();
        }
        writer
            .append(&kervan_core::engine::transcript::TranscriptEntry {
                timestamp: chrono::Utc::now().to_rfc3339(),
                entry_type: kervan_core::engine::transcript::TranscriptEntryType::ToolResult,
                data: serde_json::json!({
                    "tool_use_id": "tu-fill",
                    "output": "FULL TOOL OUTPUT",
                    "is_error": false,
                }),
            })
            .await
            .unwrap();
    }
    persist_snapshot(&dir, id, &messages);
    transcript_persist::persist_compacted_transcript(Some(id), Some(&dir), &messages).await;
    let raw = std::fs::read_to_string(dir.join(format!("{id}.jsonl"))).unwrap();
    assert!(
        raw.contains("FULL ASSISTANT TEXT"),
        "assistant payload lost"
    );
    assert!(raw.contains("FULL TOOL OUTPUT"), "tool output lost");
    assert!(!raw.contains("[Old assistant message cleared"));
    assert!(!raw.contains("[Old tool result cleared"));
    let snapshot = load_session_state(&dir, id).unwrap();
    let snapshot_json = serde_json::to_string(&snapshot.messages).unwrap();
    assert!(snapshot_json.contains("FULL ASSISTANT TEXT"));
    assert!(snapshot_json.contains("FULL TOOL OUTPUT"));
}

#[test]
fn bound_repairs_unreadable_oversized_transcript_from_newer_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "torn-transcript";
    let messages = huge_history();
    let (compacted, dropped, truncated) =
        compact_messages_for_budget(&messages, 512 * 1024, 256 * 1024);
    assert!(dropped > 0 || truncated > 0);
    write_transcript(&dir, id, &messages);
    let transcript = dir.join(format!("{id}.jsonl"));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    file.write_all(&[0xff, 0xfe]).unwrap();
    persist_snapshot(&dir, id, &compacted);
    let snapshot = dir.join(format!("{id}.json"));
    let now = std::time::SystemTime::now();
    set_modified(&snapshot, now);
    set_modified(&transcript, now - std::time::Duration::from_secs(60));

    let outcome = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(outcome.compacted_sessions, 1);
    let entries = TranscriptWriter::load_from_dir(id, &dir).unwrap();
    assert!(!entries.is_empty(), "torn transcript must be rewritten");
    let second = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(second.compacted_sessions, 0);
}

#[test]
fn bound_unshrinkable_tool_unit_does_not_churn_on_boundary_identity() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap().join("sessions");
    let id = "unshrinkable-tool";
    let mut input = serde_json::Map::new();
    for i in 0..6000 {
        input.insert(
            format!("key{i:05}"),
            Value::String(format!("v{}", "a".repeat(200))),
        );
    }
    let tool = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::ToolUse {
                    id: "tu-big".to_string(),
                    name: "Write".to_string(),
                    input: Value::Object(input),
                }],
                stop_reason: Some("tool_use".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    };
    let messages = vec![user_message("old request"), tool];
    write_transcript(&dir, id, &messages);
    persist_snapshot(&dir, id, &messages);

    let first = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(first.compacted_sessions, 1);
    let transcript_after = std::fs::read(dir.join(format!("{id}.jsonl"))).unwrap();
    let snapshot_after = std::fs::read(dir.join(format!("{id}.json"))).unwrap();
    let second = bound_live_transcripts(&dir, MIN_TRANSCRIPT_MAX_BYTES, &HashSet::new()).unwrap();
    assert_eq!(
        second.compacted_sessions, 0,
        "regenerated boundary identity must not rewrite unchanged artifacts"
    );
    assert_eq!(
        std::fs::read(dir.join(format!("{id}.jsonl"))).unwrap(),
        transcript_after
    );
    assert_eq!(
        std::fs::read(dir.join(format!("{id}.json"))).unwrap(),
        snapshot_after
    );
}
