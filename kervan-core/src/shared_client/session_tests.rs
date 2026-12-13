#[cfg(test)]
#[path = "session_lock_tests.rs"]
mod lock_tests;

use super::drain_submit_events;
use crate::SharedSession;
use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::model_router::budget::BudgetManager;
use kervan_core::engine::query_engine::{
    EngineEvent, EngineServices, MicroCompactConfig, QueryEngine, QueryEngineConfig, QueryResult,
    QueryStatus, ThinkingConfig,
};
use kervan_core::engine::shared_session::SessionRegistry;
use kervan_core::ipc::protocol::{
    RequestId, JSONRPC_APP_ERROR, JSONRPC_INVALID_PARAMS, JSONRPC_SESSION_MUTATION_BUSY,
};
use kervan_core::ipc::server::{IpcServer, IpcWriter};
use kervan_core::models::message::Usage;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, Mutex as TokioMutex};

async fn make_ipc_pair(
    sock_path: &std::path::Path,
) -> (
    Arc<TokioMutex<IpcWriter>>,
    kervan_core::platform::ipc::TransportStream,
) {
    let server = IpcServer::bind(sock_path).await.unwrap();
    let client = kervan_core::platform::ipc::connect(sock_path)
        .await
        .unwrap();
    let conn = server.accept().await.unwrap();
    let (_reader, writer) = conn.into_split();
    (writer, client)
}

fn test_engine_config(dir: &std::path::Path, session_id: &str) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd: dir.to_path_buf(),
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
        services: EngineServices {
            // #1098: hermetic construction — never read the real global layer.
            project_instructions_loader: Some(Arc::new(|_| None)),
            ..EngineServices::default()
        },
        api_timeout_secs: 0,
    }
}

async fn make_state(
    dir: &std::path::Path,
    session_id: &str,
) -> (
    Arc<Mutex<BudgetManager>>,
    Arc<SessionRegistry>,
    Arc<SharedSession>,
) {
    let registry = Arc::new(SessionRegistry::with_persistence_dir(dir.join("sessions")));
    let budget = Arc::new(Mutex::new(
        BudgetManager::new(10.0, 100.0).with_persist_path(dir.join("budget.json")),
    ));
    let (session, _, _, _) = registry
        .get_or_create_with_restore(
            session_id,
            || QueryEngine::new(test_engine_config(dir, session_id)),
            None,
        )
        .await;
    (budget, registry, session)
}

fn empty_usage() -> Usage {
    Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    }
}

#[tokio::test]
async fn closed_channel_without_terminal_sends_error_response() {
    let dir = tempdir().unwrap();
    let (writer, client) = make_ipc_pair(&dir.path().join("t-closed.sock")).await;
    let (budget, registry, session) = make_state(dir.path(), "s1").await;
    let (tx, rx) = mpsc::channel::<EngineEvent>(4);
    drop(tx);

    drain_submit_events(
        rx,
        budget,
        registry,
        session,
        writer,
        "s1".into(),
        1,
        RequestId::Number(7),
    )
    .await;

    let mut lines = BufReader::new(client).lines();
    let line = lines.next_line().await.unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed["id"], 7);
    assert_eq!(parsed["result"]["status"], "error");
    assert_eq!(parsed["result"]["error"]["code"], "STREAM_CLOSED");
}

#[tokio::test]
async fn socket_write_failure_still_persists_partial_turn() {
    let dir = tempdir().unwrap();
    let (writer, client) = make_ipc_pair(&dir.path().join("t-disc.sock")).await;
    let (budget, registry, session) = make_state(dir.path(), "s_disc").await;
    drop(client);

    let (tx, rx) = mpsc::channel::<EngineEvent>(4);
    tx.send(EngineEvent::AssistantChunk {
        content: "partial".into(),
        tool_use_id: None,
    })
    .await
    .unwrap();
    drop(tx);

    drain_submit_events(
        rx,
        budget,
        registry,
        session,
        writer,
        "s_disc".into(),
        1,
        RequestId::Number(9),
    )
    .await;

    assert!(dir.path().join("sessions").join("s_disc.json").exists());
}

#[tokio::test]
async fn result_cost_updates_budget_only_when_positive() {
    let dir = tempdir().unwrap();
    let budget_path = dir.path().join("budget.json");
    let (writer, _client) = make_ipc_pair(&dir.path().join("t-cost.sock")).await;
    let (budget, registry, session) = make_state(dir.path(), "s0").await;

    // Zero cost must not write budget.json
    let (tx0, rx0) = mpsc::channel::<EngineEvent>(4);
    tx0.send(EngineEvent::Result(QueryResult {
        status: QueryStatus::Complete,
        error: None,
        text: None,
        stop_reason: None,
        total_cost_usd: 0.0,
        usage: empty_usage(),
        num_turns: 1,
        duration_ms: 10,
    }))
    .await
    .unwrap();
    drain_submit_events(
        rx0,
        budget.clone(),
        registry.clone(),
        session.clone(),
        writer.clone(),
        "s0".into(),
        1,
        RequestId::Number(1),
    )
    .await;
    assert_eq!(budget.lock().unwrap().current_daily, 0.0);
    assert!(!budget_path.exists());

    // Positive cost must record and persist
    let (tx1, rx1) = mpsc::channel::<EngineEvent>(4);
    tx1.send(EngineEvent::Result(QueryResult {
        status: QueryStatus::Complete,
        error: None,
        text: None,
        stop_reason: None,
        total_cost_usd: 0.25,
        usage: empty_usage(),
        num_turns: 1,
        duration_ms: 10,
    }))
    .await
    .unwrap();
    drain_submit_events(
        rx1,
        budget.clone(),
        registry,
        session,
        writer,
        "s0".into(),
        1,
        RequestId::Number(2),
    )
    .await;
    assert!((budget.lock().unwrap().current_daily - 0.25).abs() < 1e-9);
    assert!(budget_path.exists());
}

#[tokio::test]
async fn switch_model_targets_idle_session_and_refuses_busy_with_current_model() {
    let dir = tempdir().unwrap();
    let (writer, client) = make_ipc_pair(&dir.path().join("t-switch.sock")).await;
    let (_budget, registry, caller) = make_state(dir.path(), "caller").await;
    let (target, _, _, _) = registry
        .get_or_create_with_restore(
            "target-s",
            || QueryEngine::new(test_engine_config(dir.path(), "target-s")),
            None,
        )
        .await;
    let run = |id, model: &str, sid: &str| {
        crate::shared_client::session_info::switch_model_in_registry(
            (&caller, "caller"),
            &registry,
            None,
            &writer,
            RequestId::Number(id),
            model.into(),
            Some(sid.into()),
        )
    };
    run(1, "hy4-flash", "target-s").await;
    assert_eq!(target.engine_read().await.get_model(), "hy4-flash");
    assert_eq!(caller.engine_read().await.get_model(), "test-model");
    run(2, "hy4-flash", "no-such-session").await;
    assert!(target.try_acquire_submitter(9).await);
    run(3, "other-model", "target-s").await;
    run(4, "   ", "target-s").await;
    drop(writer);
    let mut lines = BufReader::new(client).lines();
    let next_json = |line: String| -> serde_json::Value { serde_json::from_str(&line).unwrap() };
    let r1 = next_json(lines.next_line().await.unwrap().unwrap());
    assert_eq!(r1["result"]["model"], "hy4-flash");
    assert_eq!(r1["result"]["session_id"], "target-s");
    assert_eq!(r1["result"]["switched"], true);
    let r2 = next_json(lines.next_line().await.unwrap().unwrap());
    // Not-found follows the repo-wide APP_ERROR convention — never SESSION_BUSY
    // (-32001), whose value clients read as proof of a live submit turn (#978).
    assert_eq!(r2["error"]["code"], JSONRPC_APP_ERROR);
    assert!(r2["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("session not found"));
    let r3 = next_json(lines.next_line().await.unwrap().unwrap());
    assert_eq!(r3["error"]["code"], JSONRPC_SESSION_MUTATION_BUSY);
    assert_eq!(r3["error"]["data"]["current_model"], "hy4-flash");
    assert_eq!(r3["error"]["data"]["session_id"], "target-s");
    assert_eq!(r3["error"]["data"]["deferred"], false);
    let r4 = next_json(lines.next_line().await.unwrap().unwrap());
    assert_eq!(r4["error"]["code"], JSONRPC_INVALID_PARAMS);
}
