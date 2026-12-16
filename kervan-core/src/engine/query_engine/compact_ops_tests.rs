use std::path::PathBuf;
use std::sync::Arc;

use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::compact::pre_query::{CompactPlan, EMERGENCY_TAIL_KEEP};
use crate::engine::query_engine::{EngineServices, QueryEngine, QueryEngineConfig, ThinkingConfig};
use crate::engine::transcript::TranscriptWriter;
use crate::engine::transcript_persist;
use crate::models::message::{ApiUserMessage, Message, MessageContent};
use serde_json::Value;

fn plain_user(text: &str) -> Message {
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

fn test_engine(session_id: &str, sessions_dir: &std::path::Path) -> QueryEngine {
    test_engine_with_memory(session_id, sessions_dir, None)
}

fn test_engine_with_memory(
    session_id: &str,
    sessions_dir: &std::path::Path,
    session_memory: Option<Arc<crate::engine::session_memory::SessionMemory>>,
) -> QueryEngine {
    let cwd = sessions_dir
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| sessions_dir.to_path_buf());
    let config = QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: Some(0),
            api_path: None,
        })),
        model: "claude-sonnet-4-20250514".to_string(),
        thinking_config: ThinkingConfig::Disabled,
        max_turns: None,
        max_budget_usd: None,
        custom_system_prompt: None,
        append_system_prompt: None,
        session_id: Some(session_id.to_string()),
        fallback_models: vec![],
        max_retries_per_model: 0,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        max_tokens: 16_384,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory,
        services: EngineServices {
            sessions_dir: Some(sessions_dir.to_path_buf()),
            project_instructions_loader: Some(Arc::new(|_| None)),
            ..EngineServices::default()
        },
        micro_compact: crate::engine::query_engine::MicroCompactConfig::default(),
        api_timeout_secs: 1,
    };
    QueryEngine::new(config)
}

#[tokio::test]
async fn pre_query_tail_trim_persists_history_without_duplicating_current_prompt() {
    let temp = crate::test_support::CanonTestDir::new();
    let sessions = temp.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let id = "pre-1";
    let msgs: Vec<Message> = (0..150).map(|i| plain_user(&format!("m{i}"))).collect();
    let mut writer = TranscriptWriter::open_in_dir(id, &sessions).await.unwrap();
    for entry in transcript_persist::entries_from_messages(&msgs) {
        writer.append(&entry).await.unwrap();
    }
    let mut engine = test_engine(id, &sessions);
    engine.set_messages(msgs);
    let tokens_before = crate::engine::query_engine::estimate_tokens(engine.get_messages());

    let changed = engine
        .execute_pre_query_compact(CompactPlan::TailTrim, 0)
        .await;
    assert!(changed, "tail trim must compact 150 messages");
    assert_eq!(engine.get_messages().len(), EMERGENCY_TAIL_KEEP);

    let entries = TranscriptWriter::load_from_dir(id, &sessions).unwrap();
    assert_eq!(
        entries.len(),
        EMERGENCY_TAIL_KEEP - 1,
        "persistence omits the trailing current user prompt so the loop appends it once"
    );
    let reloaded = crate::engine::transcript::rebuild_messages_from_transcript(&entries);
    let tokens_after = crate::engine::query_engine::estimate_tokens(&reloaded);
    assert!(tokens_after < tokens_before);
}

#[tokio::test]
async fn pre_query_session_memory_compact_persists_transcript_and_snapshot() {
    let temp = crate::test_support::CanonTestDir::new();
    let sessions = temp.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let id = "pre-memory";
    std::fs::write(
        sessions.join(format!("{id}.memory.md")),
        "SUMMARY: earlier work happened here.",
    )
    .unwrap();
    let memory = Arc::new(crate::engine::session_memory::SessionMemory::load_in(
        &sessions, id,
    ));
    let msgs: Vec<Message> = (0..30)
        .map(|i| plain_user(&format!("m{i} {}", "detail ".repeat(80))))
        .collect();
    {
        let mut writer = TranscriptWriter::open_in_dir(id, &sessions).await.unwrap();
        for entry in transcript_persist::entries_from_messages(&msgs) {
            writer.append(&entry).await.unwrap();
        }
    }
    let now = chrono::Utc::now().to_rfc3339();
    crate::engine::session_persistence::persist_session_state(
        &sessions,
        &crate::engine::session_persistence::PersistedSession {
            schema_version: crate::engine::session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: id.to_string(),
            cwd: temp.path().to_string_lossy().to_string(),
            model: "claude-sonnet-4-20250514".to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: msgs.clone(),
            memory_summary: Some("SUMMARY: earlier work happened here.".to_string()),
            session_type: crate::engine::session_persistence::SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();
    let mut engine = test_engine_with_memory(id, &sessions, Some(Arc::clone(&memory)));
    engine.set_messages(msgs);

    let changed = engine
        .execute_pre_query_compact(CompactPlan::SessionMemory, 0)
        .await;
    assert!(changed, "session-memory compaction must change history");
    let entries = TranscriptWriter::load_from_dir(id, &sessions).unwrap();
    assert_eq!(entries.len(), engine.get_messages().len() - 1);
    let reloaded = crate::engine::transcript::rebuild_messages_from_transcript(&entries);
    assert!(
        reloaded.iter().any(|m| matches!(
            &m.content,
            MessageContent::System {
                subtype: crate::models::message::SystemSubtype::CompactBoundary,
                ..
            }
        )),
        "rewritten transcript must keep the CompactBoundary marker"
    );
    let snapshot = crate::engine::session_persistence::load_session_state(&sessions, id).unwrap();
    assert_eq!(snapshot.messages.len(), entries.len());
}
