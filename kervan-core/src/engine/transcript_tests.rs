use super::*;
use crate::test_support::CanonTestDir;
use serde_json::json;

/// Create an empty transcript file with a deterministic mtime so
/// "newest" comparisons are stable.
fn write_session_file(dir: &std::path::Path, session_id: &str, modified: std::time::SystemTime) {
    let path = dir.join(format!("{}.jsonl", session_id));
    std::fs::write(&path, "").unwrap();
    let f = std::fs::File::options().write(true).open(&path).unwrap();
    f.set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

fn unix_time(secs: u64) -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs)
}

#[test]
fn test_resume_prefers_exact_session_id() {
    let dir = CanonTestDir::new();
    let hash = cwd_identity_hash("/proj");
    write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
    write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));

    let found =
        find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-default", hash)).unwrap();
    assert_eq!(found, format!("{}-default", hash));
}

#[test]
fn test_resume_never_adopts_other_surface() {
    let dir = CanonTestDir::new();
    let hash = cwd_identity_hash("/proj");
    write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
    write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));

    // The preferred surface (`-web`) has no transcript at all: the
    // newer cross-surface file must not be adopted.
    let found = find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-web", hash));
    assert_eq!(found, None);
}

#[test]
fn test_resume_prefers_older_same_surface_over_newer_cross_surface() {
    let dir = CanonTestDir::new();
    let hash = cwd_identity_hash("/proj");
    write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));
    write_session_file(dir.path(), &format!("{}-default", hash), unix_time(1000));
    write_session_file(dir.path(), &format!("{}-web", hash), unix_time(500));

    // `-web` has no exact match, but its own older transcript exists —
    // the same-surface fallback must return it, not the newer telegram.
    let found =
        find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-web", hash)).unwrap();
    assert_eq!(found, format!("{}-web", hash));
}

#[test]
fn test_resume_matches_legacy_hash_same_surface() {
    let dir = CanonTestDir::new();
    let hash = cwd_identity_hash("/proj");
    write_session_file(
        dir.path(),
        &format!("{}-default", &hash[..8]),
        unix_time(1000),
    );

    let found =
        find_latest_session_for_cwd_in(dir.path(), "/proj", &format!("{}-default", hash)).unwrap();
    assert_eq!(found, format!("{}-default", &hash[..8]));
}

#[test]
fn test_resume_surfaceless_preferred_never_adopts() {
    let dir = CanonTestDir::new();
    let hash = cwd_identity_hash("/proj");
    write_session_file(dir.path(), &format!("{}-telegram", hash), unix_time(2000));

    // Ephemeral job sessions have no surface — never resume another's.
    let found = find_latest_session_for_cwd_in(dir.path(), "/proj", "cron-ab12cd34");
    assert_eq!(found, None);
}

#[test]
fn test_session_surface_extraction() {
    let hash = cwd_identity_hash("/proj");
    assert_eq!(
        session_surface(&format!("{}-telegram", hash), &hash),
        Some("telegram")
    );
    assert_eq!(
        session_surface(&format!("{}-default", &hash[..8]), &hash),
        Some("default")
    );
    assert_eq!(session_surface(&hash, &hash), None);
    assert_eq!(session_surface("cron-ab12cd34", &hash), None);
    assert_eq!(session_surface(&format!("{}-", hash), &hash), None);
}

/// Helper to create a test TranscriptEntry.
fn make_entry(entry_type: TranscriptEntryType, data: Value) -> TranscriptEntry {
    TranscriptEntry {
        timestamp: chrono::Utc::now().to_rfc3339(),
        entry_type,
        data,
    }
}

#[test]
fn test_transcript_entry_serialization_roundtrip() {
    let entry = make_entry(
        TranscriptEntryType::UserMessage,
        json!({"role": "user", "content": "hello"}),
    );
    let json_str = serde_json::to_string(&entry).unwrap();
    let deserialized: TranscriptEntry = serde_json::from_str(&json_str).unwrap();
    assert_eq!(entry, deserialized);
}

#[test]
fn test_transcript_entry_type_variants() {
    let types = vec![
        TranscriptEntryType::UserMessage,
        TranscriptEntryType::AssistantMessage,
        TranscriptEntryType::ToolUse,
        TranscriptEntryType::ToolResult,
        TranscriptEntryType::SystemEvent,
    ];
    for t in types {
        let entry = make_entry(t.clone(), json!({}));
        let json_str = serde_json::to_string(&entry).unwrap();
        let deserialized: TranscriptEntry = serde_json::from_str(&json_str).unwrap();
        assert_eq!(entry.entry_type, deserialized.entry_type);
    }
}

#[tokio::test]
async fn test_write_and_load_roundtrip() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");

    let session_id = "test-roundtrip-session";
    let entries = vec![
        make_entry(
            TranscriptEntryType::UserMessage,
            json!({"content": "hello"}),
        ),
        make_entry(
            TranscriptEntryType::AssistantMessage,
            json!({"content": "hi there"}),
        ),
        make_entry(
            TranscriptEntryType::ToolUse,
            json!({"tool": "bash", "input": {"cmd": "ls"}}),
        ),
        make_entry(
            TranscriptEntryType::ToolResult,
            json!({"output": "file.txt"}),
        ),
    ];

    // Write entries
    {
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        assert_eq!(writer.session_id(), session_id);
        for entry in &entries {
            writer.append(entry).await.unwrap();
        }
    }

    // Load and verify
    let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
    assert_eq!(loaded.len(), entries.len());
    for (original, loaded_entry) in entries.iter().zip(loaded.iter()) {
        assert_eq!(original.entry_type, loaded_entry.entry_type);
        assert_eq!(original.data, loaded_entry.data);
        assert_eq!(original.timestamp, loaded_entry.timestamp);
    }

    // Load async and verify
    let loaded_async = TranscriptWriter::load_from_dir_async(session_id, &sessions_dir)
        .await
        .unwrap();
    assert_eq!(loaded_async.len(), entries.len());
}

#[tokio::test]
async fn test_corrupted_lines_skipped() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");

    let session_id = "test-corrupted-session";

    // Write a valid entry
    {
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        let entry = make_entry(
            TranscriptEntryType::UserMessage,
            json!({"content": "valid"}),
        );
        writer.append(&entry).await.unwrap();
    }

    // Manually append a corrupted line
    let path = sessions_dir.join(format!("{}.jsonl", session_id));
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(file, "{{this is not valid json}}").unwrap();
    writeln!(file).unwrap(); // empty line

    // Write another valid entry
    {
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        let entry = make_entry(
            TranscriptEntryType::AssistantMessage,
            json!({"content": "also valid"}),
        );
        writer.append(&entry).await.unwrap();
    }

    // Load should skip corrupted and empty lines
    let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].entry_type, TranscriptEntryType::UserMessage);
    assert_eq!(loaded[1].entry_type, TranscriptEntryType::AssistantMessage);
}

#[tokio::test]
async fn test_torn_tail_repaired_on_reopen_and_not_glued() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let session_id = "test-torn-tail-session";

    let first = make_entry(TranscriptEntryType::UserMessage, json!({"content": "one"}));
    let second = make_entry(
        TranscriptEntryType::AssistantMessage,
        json!({"content": "two"}),
    );
    {
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        writer.append(&first).await.unwrap();
        writer.append(&second).await.unwrap();
    }

    // Simulate a short write: a partial JSON line with no trailing
    // newline (a crash/ENOSPC mid-append).
    let path = sessions_dir.join(format!("{}.jsonl", session_id));
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "{{\"torn\"").unwrap();
    }

    // Reopening repairs the torn tail before the next append.
    let third = make_entry(TranscriptEntryType::ToolResult, json!({"output": "three"}));
    {
        let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
        writer.append(&third).await.unwrap();
    }

    // The torn bytes are gone and the new record starts on a fresh line.
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(
        !raw.contains("\"torn\""),
        "torn tail must be truncated on open, got: {raw}"
    );
    assert!(raw.ends_with('\n'));

    // Both old records survived and the post-repair record parses too —
    // nothing was glued into an unparsable line.
    let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
    assert_eq!(loaded.len(), 3);
    assert_eq!(loaded[0].entry_type, TranscriptEntryType::UserMessage);
    assert_eq!(loaded[1].entry_type, TranscriptEntryType::AssistantMessage);
    assert_eq!(loaded[2].entry_type, TranscriptEntryType::ToolResult);
    assert_eq!(loaded[2].data, json!({"output": "three"}));
}

#[tokio::test]
async fn test_fully_torn_file_is_reset_on_open() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let session_id = "test-all-torn-session";

    let path = sessions_dir.join(format!("{}.jsonl", session_id));
    std::fs::create_dir_all(&sessions_dir).unwrap();
    std::fs::write(&path, "{\"no newline at all\"").unwrap();

    let entry = make_entry(TranscriptEntryType::UserMessage, json!({"content": "hi"}));
    let mut writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
        .await
        .unwrap();
    writer.append(&entry).await.unwrap();

    // The whole file was a torn tail: truncated to zero, then the new
    // record is the only content.
    let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].data, json!({"content": "hi"}));
}

#[test]
fn test_load_nonexistent_session_returns_error() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();

    let result = TranscriptWriter::load_from_dir("nonexistent-session-id", &sessions_dir);
    assert!(result.is_err());
}

#[tokio::test]
async fn test_empty_file_loads_empty_vec() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");

    let session_id = "test-empty-session";

    // Create an empty file by opening and immediately closing
    {
        let _writer = TranscriptWriter::open_in_dir(session_id, &sessions_dir)
            .await
            .unwrap();
    }

    let loaded = TranscriptWriter::load_from_dir(session_id, &sessions_dir).unwrap();
    assert!(loaded.is_empty());
}

#[test]
fn test_rebuild_messages_from_transcript() {
    use crate::models::message::{
        ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
    };

    let user_msg = Message {
        uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
        timestamp: "2024-01-15T10:30:00Z".to_string(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    };

    let assistant_msg = Message {
        uuid: "550e8400-e29b-41d4-a716-446655440001".to_string(),
        timestamp: "2024-01-15T10:30:01Z".to_string(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text {
                    text: "hi".to_string(),
                }],
                stop_reason: Some("end_turn".to_string()),
                usage: None,
            },
            cost_usd: 0.001,
            duration_ms: 100,
        },
    };

    let entries = vec![
        TranscriptEntry {
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            entry_type: TranscriptEntryType::UserMessage,
            data: serde_json::to_value(&user_msg).unwrap(),
        },
        TranscriptEntry {
            timestamp: "2024-01-15T10:30:01Z".to_string(),
            entry_type: TranscriptEntryType::AssistantMessage,
            data: serde_json::to_value(&assistant_msg).unwrap(),
        },
        TranscriptEntry {
            timestamp: "2024-01-15T10:30:02Z".to_string(),
            entry_type: TranscriptEntryType::ToolUse,
            data: json!({"tool_name": "bash", "input": {}}),
        },
        TranscriptEntry {
            timestamp: "2024-01-15T10:30:03Z".to_string(),
            entry_type: TranscriptEntryType::ToolResult,
            data: json!({"output": "ok"}),
        },
    ];

    let messages = rebuild_messages_from_transcript(&entries);
    // UserMessage, AssistantMessage, and a ToolResult user message
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].uuid, user_msg.uuid);
    assert_eq!(messages[1].uuid, assistant_msg.uuid);
    // Third message should be a user message with tool results
    if let MessageContent::User { message: msg, .. } = &messages[2].content {
        assert_eq!(msg.role, "user");
    } else {
        panic!("Expected User message with tool results");
    }
}

#[test]
fn test_align_cut_snaps_back_to_user_turn() {
    use TranscriptEntryType as T;
    let entries = vec![
        make_entry(T::UserMessage, json!({})),
        make_entry(T::AssistantMessage, json!({})),
        make_entry(T::ToolUse, json!({})),
        make_entry(T::ToolResult, json!({})),
        make_entry(T::UserMessage, json!({})),
        make_entry(T::AssistantMessage, json!({})),
    ];
    // Cut lands on the second turn's start → unchanged.
    assert_eq!(align_cut_to_user_turn(&entries, 4), 4);
    // Cut lands mid-turn (AssistantMessage) → snaps back to turn start.
    assert_eq!(align_cut_to_user_turn(&entries, 5), 4);
    // Cut lands on a ToolResult → snaps back past the whole first turn.
    assert_eq!(align_cut_to_user_turn(&entries, 3), 0);
    assert_eq!(align_cut_to_user_turn(&entries, 0), 0);
}

#[test]
fn test_align_cut_without_user_message_drops_tail() {
    use TranscriptEntryType as T;
    let entries = vec![
        make_entry(T::AssistantMessage, json!({})),
        make_entry(T::ToolResult, json!({})),
    ];
    // No UserMessage anywhere → the tail would be pair-less; drop it.
    assert_eq!(align_cut_to_user_turn(&entries, 1), 2);
}

#[test]
fn test_rebuild_limited_starts_at_complete_user_turn() {
    use crate::models::message::{
        ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
    };
    let make_user = |text: &str| Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: "2024-01-15T10:30:00Z".to_string(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    };
    let make_assistant = |tool_id: Option<&str>| {
        let blocks = match tool_id {
            Some(id) => vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: "Bash".to_string(),
                input: json!({}),
            }],
            None => vec![ContentBlock::Text {
                text: "done".to_string(),
            }],
        };
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: "2024-01-15T10:30:01Z".to_string(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: blocks,
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        }
    };
    // Three turns: [U, A(tool_use), TR] × 2 + [U, A(text)]
    let entries = vec![
        make_entry(
            TranscriptEntryType::UserMessage,
            serde_json::to_value(make_user("t1")).unwrap(),
        ),
        make_entry(
            TranscriptEntryType::AssistantMessage,
            serde_json::to_value(make_assistant(Some("tu_1"))).unwrap(),
        ),
        make_entry(
            TranscriptEntryType::ToolResult,
            json!({"tool_use_id": "tu_1", "output": "out1", "is_error": false}),
        ),
        make_entry(
            TranscriptEntryType::UserMessage,
            serde_json::to_value(make_user("t2")).unwrap(),
        ),
        make_entry(
            TranscriptEntryType::AssistantMessage,
            serde_json::to_value(make_assistant(Some("tu_2"))).unwrap(),
        ),
        make_entry(
            TranscriptEntryType::ToolResult,
            json!({"tool_use_id": "tu_2", "output": "out2", "is_error": false}),
        ),
        make_entry(
            TranscriptEntryType::UserMessage,
            serde_json::to_value(make_user("t3")).unwrap(),
        ),
        make_entry(
            TranscriptEntryType::AssistantMessage,
            serde_json::to_value(make_assistant(None)).unwrap(),
        ),
    ];

    // Raw cut (8-4=4) would start at turn 2's AssistantMessage; the
    // aligned cut starts at turn 2's UserMessage instead.
    let messages = rebuild_messages_from_transcript_limited(&entries, 4, None);
    assert!(!messages.is_empty());
    // First rebuilt message must be a plain user text message — never a
    // synthetic tool-result flush.
    match &messages[0].content {
        MessageContent::User { message, .. } => {
            assert_eq!(message.content, Value::String("t2".to_string()));
        }
        other => panic!("expected user text message first, got {:?}", other),
    }
}

#[test]
fn test_rebuild_limited_zero_max_entries_yields_empty() {
    use crate::models::message::{ApiUserMessage, Message, MessageContent};
    let msg = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: "2024-01-15T10:30:00Z".to_string(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    };
    let entries = vec![make_entry(
        TranscriptEntryType::UserMessage,
        serde_json::to_value(&msg).unwrap(),
    )];
    assert!(rebuild_messages_from_transcript_limited(&entries, 0, Some("summary")).is_empty());
}

#[tokio::test]
async fn test_rollback_does_not_truncate_concurrent_append() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let path = sessions_dir.join("race-session.jsonl");

    // Writer A's failed payload would have produced this exact length.
    let base = b"{\"complete\":\"line\"}\n";
    let payload = b"{\"partial\":\"write\"}\n";
    std::fs::write(&path, [base.as_slice(), payload.as_slice()].concat()).unwrap();
    let pre_write_len = base.len() as u64;

    // Writer B appends a complete entry after A's failed write.
    let other = b"{\"other\":\"writer\"}\n";
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(other).unwrap();
    }

    TranscriptWriter::rollback_append_if_owned(&path, pre_write_len, payload.len() as u64).await;

    let content = std::fs::read(&path).unwrap();
    let expected = [base.as_slice(), payload.as_slice(), other.as_slice()].concat();
    assert_eq!(
        content, expected,
        "a concurrent append must survive another writer's rollback"
    );
}

#[tokio::test]
async fn test_rollback_removes_own_payload_when_unchanged() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let path = sessions_dir.join("rollback-session.jsonl");

    let base = b"{\"complete\":\"line\"}\n";
    let payload = b"{\"partial\":\"write\"}\n";
    std::fs::write(&path, [base.as_slice(), payload.as_slice()].concat()).unwrap();

    TranscriptWriter::rollback_append_if_owned(&path, base.len() as u64, payload.len() as u64)
        .await;

    assert_eq!(std::fs::read(&path).unwrap(), base.to_vec());
}

#[test]
fn test_load_surfaces_invalid_utf8_read_error() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let path = sessions_dir.join("bad-utf8.jsonl");

    let valid = make_entry(TranscriptEntryType::UserMessage, json!({"content": "ok"}));
    let mut bytes = serde_json::to_string(&valid).unwrap().into_bytes();
    bytes.push(b'\n');
    bytes.extend_from_slice(b"{\"bad\": \xff\xfe}\n"); // invalid UTF-8
    std::fs::write(&path, bytes).unwrap();

    let err = TranscriptWriter::load_from_dir("bad-utf8", &sessions_dir)
        .expect_err("an unreadable line must surface as an error");
    assert!(
        err.to_string().contains("byte offset"),
        "error should locate the bad line: {err}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn append_reasserts_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let id = "perm-session";
    let mut writer = TranscriptWriter::open_in_dir(id, &sessions_dir)
        .await
        .unwrap();
    let path = sessions_dir.join(format!("{id}.jsonl"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    writer
        .append(&make_entry(
            TranscriptEntryType::UserMessage,
            json!({"content": "ok"}),
        ))
        .await
        .unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "append must keep the transcript owner-only");
}

#[cfg(unix)]
#[tokio::test]
async fn append_rejects_a_symlinked_transcript_path() {
    let dir = CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let id = "symlink-session";
    let mut writer = TranscriptWriter::open_in_dir(id, &sessions_dir)
        .await
        .unwrap();
    let path = sessions_dir.join(format!("{id}.jsonl"));
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, "safe").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    let err = writer
        .append(&make_entry(
            TranscriptEntryType::UserMessage,
            json!({"content": "escape"}),
        ))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("symbolic link"),
        "append must reject a symlinked path: {err}"
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "safe");
}
