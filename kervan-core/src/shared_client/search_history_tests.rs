//! Handler-level E2E tests for `scm_search_history` (#1431).

use super::scm_search_history_with_db;
use crate::SharedSession;
use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::cross_session_db::{CrossSessionDb, SessionIndex};
use kervan_core::engine::query_engine::{
    EngineServices, MicroCompactConfig, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use kervan_core::engine::shared_session::SessionRegistry;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::ipc::server::{IpcConnection, IpcServer, IpcWriter};
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as TokioMutex;

async fn loopback_ipc(dir: &Path) -> (IpcConnection, Arc<TokioMutex<IpcWriter>>) {
    let sock = dir.join("search-history-test.sock");
    let server = IpcServer::bind(&sock).await.expect("bind loopback ipc");
    let (client_res, server_res) =
        tokio::join!(kervan_core::platform::ipc::connect(&sock), server.accept());
    let client = IpcConnection::from_stream(client_res.expect("connect loopback ipc"));
    let (_, writer) = server_res.expect("accept loopback ipc").into_split();
    (client, writer)
}

async fn recv_json(client: &mut IpcConnection) -> serde_json::Value {
    let msg = tokio::time::timeout(Duration::from_secs(5), client.recv_message())
        .await
        .expect("timed out waiting for IPC response")
        .expect("ipc recv error");
    serde_json::to_value(msg).unwrap()
}

async fn make_session(dir: &Path, session_id: &str) -> Arc<SharedSession> {
    let registry = SessionRegistry::with_persistence_dir(dir.join("sessions"));
    let cfg = QueryEngineConfig {
        cwd: dir.to_path_buf(),
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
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
            project_instructions_loader: Some(Arc::new(|_| None)),
            ..EngineServices::default()
        },
        api_timeout_secs: 0,
    };
    let (session, _, _, _) = registry
        .get_or_create_with_restore(session_id, || QueryEngine::new(cfg), None)
        .await;
    session
}

fn user_msg(uuid: &str, ts: &str, content: serde_json::Value) -> Message {
    Message {
        uuid: uuid.to_string(),
        timestamp: ts.to_string(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content,
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assistant_msg(uuid: &str, ts: &str, text: &str) -> Message {
    Message {
        uuid: uuid.to_string(),
        timestamp: ts.to_string(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                stop_reason: None,
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn seed_two_project_db(db_path: &Path) -> CrossSessionDb {
    let db = CrossSessionDb::with_path(&db_path.to_path_buf()).expect("open temp CrossSessionDb");
    db.index_session(SessionIndex {
        id: "sess-alpha".to_string(),
        cwd: "/projects/alpha".to_string(),
        model: "test-model".to_string(),
        started_at: "2026-01-01T10:00:00Z".to_string(),
        ended_at: "2026-01-01T10:05:00Z".to_string(),
        turn_count: 2,
        cost_usd: 0.01,
    })
    .unwrap();
    db.index_message(
        "sess-alpha",
        "user",
        "Alpha preamble before deploy",
        "2026-01-01T10:00:01Z",
    )
    .unwrap();
    db.index_message(
        "sess-alpha",
        "assistant",
        "Deploying kubernetes cluster with kubernetes manifests and kubernetes probes",
        "2026-01-01T10:01:00Z",
    )
    .unwrap();
    db.index_message(
        "sess-alpha",
        "user",
        "Alpha verification after deploy",
        "2026-01-01T10:02:00Z",
    )
    .unwrap();

    db.index_session(SessionIndex {
        id: "sess-beta".to_string(),
        cwd: "/projects/beta".to_string(),
        model: "test-model".to_string(),
        started_at: "2026-01-02T10:00:00Z".to_string(),
        ended_at: "2026-01-02T10:05:00Z".to_string(),
        turn_count: 1,
        cost_usd: 0.02,
    })
    .unwrap();
    db.index_message(
        "sess-beta",
        "user",
        "Brief kubernetes mention in beta",
        "2026-01-02T10:00:01Z",
    )
    .unwrap();
    db.index_message(
        "sess-beta",
        "assistant",
        "Beta secret follow-up that must stay isolated",
        "2026-01-02T10:00:02Z",
    )
    .unwrap();
    db
}

#[tokio::test]
async fn search_history_returns_ranked_cross_project_hits_with_metadata_and_limit() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("cross_session.db");
    let db = seed_two_project_db(&db_path);

    let (mut client, writer) = loopback_ipc(dir.path()).await;
    let session = make_session(dir.path(), "sess-current").await;

    scm_search_history_with_db(
        &session,
        &writer,
        RequestId::Number(11),
        "kubernetes".to_string(),
        10,
        Ok(db),
    )
    .await;

    let resp = recv_json(&mut client).await;
    assert_eq!(resp["id"], 11);
    assert!(resp.get("error").is_none(), "unexpected error: {resp}");
    let result = &resp["result"];
    assert_eq!(result["query"], "kubernetes");
    assert_eq!(result["count"], 2);

    let hits = result["results"].as_array().expect("results array");
    assert_eq!(hits.len(), 2);
    // Higher term-frequency hit (sess-alpha) ranks ahead of sess-beta (more negative BM25).
    assert_eq!(hits[0]["session_id"], "sess-alpha");
    assert_eq!(hits[0]["cwd"], "/projects/alpha");
    assert_eq!(hits[0]["timestamp"], "2026-01-01T10:01:00Z");
    assert!(hits[0]["rank"].as_f64().is_some());
    // Cross-project search spans all indexed projects while context snippets stay
    // isolated to each hit's own session.
    assert_eq!(hits[1]["session_id"], "sess-beta");
    assert_eq!(hits[1]["cwd"], "/projects/beta");
    assert_eq!(hits[1]["timestamp"], "2026-01-02T10:00:01Z");
    assert!(hits[0]["rank"].as_f64().unwrap() <= hits[1]["rank"].as_f64().unwrap());

    let alpha_snippet = hits[0]["snippet"].as_str().unwrap();
    assert!(alpha_snippet.contains("Alpha preamble before deploy"));
    assert!(alpha_snippet.contains("Alpha verification after deploy"));
    assert!(
        !alpha_snippet.contains("Beta secret follow-up"),
        "context leaked across sessions: {alpha_snippet}"
    );

    // Limit enforcement: max_results=1 returns only the top-ranked hit.
    let db_reopened = CrossSessionDb::with_path(&db_path).unwrap();
    scm_search_history_with_db(
        &session,
        &writer,
        RequestId::Number(12),
        "kubernetes".to_string(),
        1,
        Ok(db_reopened),
    )
    .await;
    let limited = recv_json(&mut client).await;
    assert_eq!(limited["id"], 12);
    assert_eq!(limited["result"]["count"], 1);
    assert_eq!(limited["result"]["results"].as_array().unwrap().len(), 1);
    assert_eq!(limited["result"]["results"][0]["session_id"], "sess-alpha");
}

#[tokio::test]
async fn search_history_no_match_returns_empty_result_not_error() {
    let dir = tempfile::tempdir().unwrap();
    let db = seed_two_project_db(&dir.path().join("cross_session.db"));

    let (mut client, writer) = loopback_ipc(dir.path()).await;
    let session = make_session(dir.path(), "sess-nomatch").await;

    scm_search_history_with_db(
        &session,
        &writer,
        RequestId::Number(21),
        "xyznonexistenttoken999".to_string(),
        5,
        Ok(db),
    )
    .await;

    let resp = recv_json(&mut client).await;
    assert_eq!(resp["id"], 21);
    assert!(
        resp.get("error").is_none(),
        "expected empty result, not error: {resp}"
    );
    assert_eq!(resp["result"]["query"], "xyznonexistenttoken999");
    assert_eq!(resp["result"]["count"], 0);
    assert!(resp["result"]["results"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn search_history_falls_back_to_in_memory_session_when_db_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let (mut client, writer) = loopback_ipc(dir.path()).await;
    let session = make_session(dir.path(), "sess-fallback").await;

    session.engine_write().await.set_messages(vec![
        user_msg(
            "u1",
            "2026-01-03T01:00:00Z",
            serde_json::json!("older needle string"),
        ),
        assistant_msg(
            "a1",
            "2026-01-03T02:00:00Z",
            "café résumé needle 日本語 context",
        ),
        user_msg(
            "u2",
            "2026-01-03T03:00:00Z",
            serde_json::json!("unrelated message"),
        ),
        user_msg(
            "u3",
            "2026-01-03T04:00:00Z",
            serde_json::json!([{"type": "text", "text": "newest block needle hit"}]),
        ),
    ]);

    scm_search_history_with_db(
        &session,
        &writer,
        RequestId::Number(31),
        "NEEDLE".to_string(),
        2,
        Err("Cannot resolve home directory".to_string()),
    )
    .await;
    let resp = recv_json(&mut client).await;
    assert_eq!(resp["id"], 31);
    assert!(resp.get("error").is_none(), "unexpected error: {resp}");
    assert_eq!(resp["result"]["query"], "NEEDLE");
    assert_eq!(resp["result"]["count"], 2);

    let hits = resp["result"]["results"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    // In-memory fallback iterates newest-first and caps at max_results.
    assert_eq!(hits[0]["role"], "user");
    assert_eq!(hits[0]["timestamp"], "2026-01-03T04:00:00Z");
    assert!(hits[0]["snippet"]
        .as_str()
        .unwrap()
        .contains("newest block needle hit"));

    assert_eq!(hits[1]["role"], "assistant");
    assert_eq!(hits[1]["timestamp"], "2026-01-03T02:00:00Z");
    assert!(hits[1]["snippet"].as_str().unwrap().contains("needle"));

    // No-match in fallback mode also returns empty results without error.
    scm_search_history_with_db(
        &session,
        &writer,
        RequestId::Number(32),
        "absent_in_memory".to_string(),
        5,
        Err("Cannot resolve home directory".to_string()),
    )
    .await;
    let empty = recv_json(&mut client).await;
    assert_eq!(empty["id"], 32);
    assert!(empty.get("error").is_none(), "unexpected error: {empty}");
    assert_eq!(empty["result"]["count"], 0);
    assert!(empty["result"]["results"].as_array().unwrap().is_empty());
}

#[test]
fn dispatch_projects_routes_search_history_to_handler() {
    let dispatch = include_str!("dispatch_projects.rs");
    let marker = "ClientMethod::SearchHistory";
    let arm_start = dispatch
        .find(marker)
        .expect("ClientMethod::SearchHistory arm missing from dispatch_projects.rs");
    let after_marker = &dispatch[arm_start + marker.len()..];
    let arm_end = after_marker
        .find("ClientMethod::")
        .or_else(|| after_marker.find("_ =>"))
        .unwrap_or(after_marker.len());
    let arm = &after_marker[..arm_end];
    let compact: String = arm.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        compact.contains("scm_search_history(session,writer,id,query,max_results).await"),
        "expected ClientMethod::SearchHistory arm to invoke scm_search_history, got: {arm}"
    );
}
