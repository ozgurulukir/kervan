//! Hermetic end-to-end check of the shared snapshot builder (#776/#777).

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::query_engine::{
    EngineServices, MicroCompactConfig, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use kervan_core::engine::session_persistence::upsert_registry_entry;
use kervan_core::engine::session_snapshot::{health_payload, sample};
use kervan_core::engine::shared_session::SessionRegistry;

/// Hermetic services bundle (#1098): construction never reads the real
/// state-root global layer.
fn hermetic_services() -> EngineServices {
    EngineServices {
        project_instructions_loader: Some(std::sync::Arc::new(|_| None)),
        ..EngineServices::default()
    }
}

fn engine_config(cwd: &Path, session_id: &str) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd: cwd.to_path_buf(),
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        })),
        model: "test-model".to_string(),
        thinking_config: ThinkingConfig::Disabled,
        max_turns: None,
        max_budget_usd: None,
        custom_system_prompt: None,
        append_system_prompt: None,
        session_id: Some(session_id.to_string()),
        fallback_models: vec![],
        max_retries_per_model: 1,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        parent_turn_id: None,
        max_tokens: 16_384,
        micro_compact: MicroCompactConfig::default(),
        max_tokens_budget: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: None,
        services: hermetic_services(),
        api_timeout_secs: 0,
    }
}

#[tokio::test]
async fn sample_reads_a_live_registry_once_for_both_surfaces() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
    let cwd = dir.path().to_path_buf();
    let session = registry
        .get_or_create("abc-web", || {
            QueryEngine::new(engine_config(&cwd, "abc-web"))
        })
        .await
        .0;
    let (submitter, _rx) = session.add_client().await;
    let (_other, _rx2) = session.add_client().await;
    assert!(session.try_acquire_submitter(submitter).await);

    let detailed = sample(&registry, Instant::now(), true).await;
    assert_eq!(detailed.live_sessions, 1);
    assert_eq!(detailed.attached_clients, 2);
    assert_eq!(detailed.sessions.len(), 1);
    assert_eq!(detailed.sessions[0].session_id, "abc-web");
    assert_eq!(detailed.sessions[0].kind, "web");
    assert_eq!(detailed.sessions[0].cwd, cwd.to_string_lossy());
    assert_eq!(detailed.sessions[0].model, "test-model");
    assert!(detailed.sessions[0].turn_busy);
    assert!(!detailed.sessions[0].turn_stalled);
    assert!(detailed.sessions[0].tokens_in.is_some());
    assert!(detailed.recent_stalls.is_empty());

    // The pre-handshake surface skips engine reads and carries no rows at all.
    let aggregate = sample(&registry, Instant::now(), false).await;
    assert_eq!(aggregate.live_sessions, 1);
    assert_eq!(aggregate.attached_clients, 2);
    assert!(aggregate.sessions.is_empty());
    assert!(health_payload(&aggregate).get("sessions").is_none());
    assert!(health_payload(&aggregate).get("process").is_some());
}

#[tokio::test]
async fn persisted_sessions_are_listed_oldest_activity_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let registry = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
    let sessions_dir = registry.persistence_dir().clone();
    // Insert out of activity order: the merge keeps the tail, so the list must
    // be ordered by `last_active`, not by registry insertion order.
    upsert_registry_entry(
        &sessions_dir,
        "newer",
        "/tmp/new",
        "2026-01-01T00:00:00Z",
        "2026-11-30T00:00:00Z",
    )
    .expect("newer entry");
    upsert_registry_entry(
        &sessions_dir,
        "older",
        "/tmp/old",
        "2026-01-01T00:00:00Z",
        "2026-01-02T00:00:00Z",
    )
    .expect("older entry");
    upsert_registry_entry(
        &sessions_dir,
        "middle",
        "/tmp/mid",
        "2026-01-01T00:00:00Z",
        "2026-06-01T00:00:00Z",
    )
    .expect("middle entry");

    let listed = registry.list_persisted_sessions().await;
    let ids: Vec<&str> = listed.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["older", "middle", "newer"]);
}
