//! Hermetic end-to-end coverage for `lc_session_close` (#605).
//! Every dependency is bound to a tempdir path seam: telemetry, user profile,
//! evolution summaries, cross-session index and session persistence all land
//! under the tempdir, never in the real `~/.kervan`.

use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::api::client::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::cross_session_db::CrossSessionDb;
use kervan_core::engine::evolution::EvolutionEngine;
use kervan_core::engine::query_engine::{
    MicroCompactConfig, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use kervan_core::engine::session_memory::SessionMemory;
use kervan_core::engine::shared_session::SessionRegistry;
use kervan_core::engine::telemetry::collector::TelemetryCollector;
use kervan_core::engine::user_profile::UserProfileManager;
use kervan_core::ipc::lifecycle_close::{lc_session_close, SessionCloseDeps};
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
};
use serde_json::json;
use tempfile::tempdir;

const SESSION_ID: &str = "close-orch-test";
const HOOK_CWD: &str = "/tmp/kervan-close-hook";
const MODEL: &str = "test-model";

fn user_msg(text: &str, timestamp: &str) -> Message {
    Message {
        uuid: format!("u-{timestamp}"),
        timestamp: timestamp.to_string(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".into(),
                content: json!(text),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assistant_msg(tool: &str, timestamp: &str) -> Message {
    Message {
        uuid: format!("a-{timestamp}"),
        timestamp: timestamp.to_string(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".into(),
                content: vec![ContentBlock::ToolUse {
                    id: "t".into(),
                    name: tool.into(),
                    input: json!({}),
                }],
                stop_reason: None,
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn make_engine(sessions_dir: &std::path::Path) -> QueryEngine {
    let memory = Arc::new(SessionMemory::load_in(sessions_dir, SESSION_ID));
    QueryEngine::new(QueryEngineConfig {
        cwd: PathBuf::from(HOOK_CWD),
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".into(),
            base_url: None,
            max_retries: None,
            api_path: None,
        })),
        model: MODEL.into(),
        thinking_config: ThinkingConfig::Disabled,
        max_turns: None,
        max_budget_usd: None,
        verbose: false,
        custom_system_prompt: None,
        append_system_prompt: None,
        session_id: Some(SESSION_ID.into()),
        fallback_models: vec![],
        max_retries_per_model: 1,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        max_tokens: 16_384,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: Some(memory),
        file_cache: None,
        tool_result_store: None,
        permission: None,
        telemetry: None,
        evolution: None,
        memory_store: None,
        tool_health: None,
        micro_compact: MicroCompactConfig::disabled(),
        sessions_dir: Some(sessions_dir.to_path_buf()),
        api_timeout_secs: 0,
    })
}

#[tokio::test]
async fn last_client_disconnect_writes_all_close_side_effects_to_tempdir() {
    let dir = tempdir().expect("tempdir");
    let sessions_dir = dir.path().join("sessions");
    let evolution_dir = dir.path().join("evolution");
    let profile_path = dir.path().join("profile").join("USER.md");
    let telemetry_path = dir.path().join("telemetry.db");
    let cross_session_path = dir.path().join("cross_session.db");

    let telemetry = Arc::new(TelemetryCollector::with_path(&telemetry_path).expect("telemetry"));
    let profile = Arc::new(UserProfileManager::with_path(profile_path.clone()));
    let evolution = Arc::new(EvolutionEngine::with_base_dir(evolution_dir.clone()));
    let registry = Arc::new(SessionRegistry::with_persistence_dir(sessions_dir.clone()));

    let mut engine = make_engine(&sessions_dir);
    engine.set_messages(vec![
        user_msg("close orchestration task", "2026-01-01T00:00:00Z"),
        assistant_msg("Read", "2026-01-01T00:00:10Z"),
        user_msg("second task", "2026-01-01T00:00:20Z"),
        assistant_msg("Bash", "2026-01-01T00:00:30Z"),
    ]);
    let (session, _) = registry.get_or_create(SESSION_ID, || engine).await;
    let (client_id, _rx) = session.add_client().await;

    lc_session_close(
        SessionCloseDeps {
            session_registry: &registry,
            evolution_engine: &evolution,
            user_profile: &profile,
            telemetry: Some(&telemetry),
            cross_session_db_path: Some(cross_session_path.clone()),
        },
        &session,
        client_id,
        SESSION_ID,
        HOOK_CWD,
    )
    .await;

    // Evolution: structured session summary + next-session review prompt.
    let summaries = std::fs::read_to_string(evolution_dir.join("session_summaries.jsonl"))
        .expect("evolution session summary written");
    assert!(summaries.contains(SESSION_ID));
    assert!(summaries.contains(MODEL));
    assert!(summaries.contains("Read") && summaries.contains("Bash"));
    assert!(evolution_dir.join("pending_review.json").exists());

    // User profile stats persisted into the injected USER.md.
    let user_md = std::fs::read_to_string(&profile_path).expect("USER.md written");
    assert!(user_md.contains("- Sessions: 1"), "{user_md}");
    assert!(user_md.contains("- Total Turns: 2"), "{user_md}");
    assert!(
        user_md.contains("Read(1)") && user_md.contains("Bash(1)"),
        "{user_md}"
    );

    // Telemetry session row under the injected SQLite path.
    let sessions = telemetry.get_sessions(10).expect("telemetry query");
    let recorded = sessions
        .iter()
        .find(|s| s.session_id == SESSION_ID)
        .expect("session recorded in telemetry");
    assert_eq!(recorded.turns, 2);
    assert_eq!(recorded.tools_used, 2);

    // Cross-session index under the injected SQLite path.
    let db = CrossSessionDb::with_path(&cross_session_path).expect("cross-session db");
    let indexed = db
        .get_recent_sessions(10)
        .into_iter()
        .find(|s| s.id == SESSION_ID)
        .expect("session indexed");
    assert_eq!(indexed.turn_count, 2);
    assert_eq!(indexed.cwd, HOOK_CWD);
    assert_eq!(indexed.model, MODEL);

    // Session memory heuristic + final persistence + registry eviction.
    let memory = std::fs::read_to_string(sessions_dir.join(format!("{SESSION_ID}.memory.md")))
        .expect("heuristic session memory written");
    assert!(memory.contains("# Session Summary"), "{memory}");
    assert!(sessions_dir.join(format!("{SESSION_ID}.json")).exists());
    assert!(
        !registry.contains(SESSION_ID).await,
        "session evicted on close"
    );
}
