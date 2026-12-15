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
    let config = QueryEngineConfig {
        cwd: PathBuf::from("/tmp"),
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
        session_memory: None,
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
    let temp = tempfile::tempdir().unwrap();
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
