//! Guard tests for per-session model addressing and single-sourced telemetry/snapshot agreement (#925).

use std::sync::Arc;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::query_engine::{
    EngineServices, MicroCompactConfig, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use kervan_core::engine::session_snapshot;
use kervan_core::engine::shared_session::SessionRegistry;
use kervan_core::engine::telemetry::collector::TelemetryCollector;
use kervan_core::engine::telemetry::types_events::TurnOutcome;
use kervan_core::ipc::protocol::{JsonRpcRequest, RequestId};
use kervan_core::ipc::router::{parse_client_method, ClientMethod};
use serde_json::json;
use tempfile::tempdir;

/// Hermetic services bundle (#1098): construction never reads the real
/// state-root global layer.
fn hermetic_services() -> EngineServices {
    EngineServices {
        project_instructions_loader: Some(std::sync::Arc::new(|_| None)),
        ..EngineServices::default()
    }
}

fn make_engine(cwd: &std::path::Path, session_id: &str, model: &str) -> QueryEngine {
    QueryEngine::new(QueryEngineConfig {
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
        model: model.to_string(),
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
    })
}

#[test]
fn switch_model_rpc_accepts_optional_session_id_and_stays_backcompat() {
    let legacy = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: "switchModel".to_string(),
        params: json!({ "model": "hy4-flash" }),
        id: RequestId::Number(1),
    };
    assert!(matches!(
        parse_client_method(&legacy).unwrap(),
        ClientMethod::SwitchModel {
            model,
            session_id: None
        } if model == "hy4-flash"
    ));

    let targeted = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: "switchModel".to_string(),
        params: json!({ "model": "hy4-flash", "session_id": "794f-default" }),
        id: RequestId::Number(2),
    };
    assert!(matches!(
        parse_client_method(&targeted).unwrap(),
        ClientMethod::SwitchModel {
            model,
            session_id: Some(sid)
        } if model == "hy4-flash" && sid == "794f-default"
    ));
}

#[tokio::test]
async fn snapshot_engine_and_telemetry_agree_after_per_session_switch() {
    let dir = tempdir().unwrap();
    let registry = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
    let (sess, _) = registry
        .get_or_create("s-target", || {
            make_engine(dir.path(), "s-target", "default-config-model")
        })
        .await;

    {
        let mut engine = sess.engine_write().await;
        engine.update_model("hy4-flash".into());
    }

    let snap = session_snapshot::sample(&registry, std::time::Instant::now(), true).await;
    assert_eq!(snap.sessions.len(), 1);
    assert_eq!(snap.sessions[0].model, "hy4-flash");
    assert_eq!(sess.engine_read().await.get_model(), "hy4-flash");

    let collector = TelemetryCollector::with_path(&dir.path().join("telemetry.db")).unwrap();
    collector
        .record_turn_detailed(
            "s-target",
            10,
            5,
            0.0,
            100,
            TurnOutcome::Completed,
            None,
            sess.engine_read().await.get_model(),
            vec![],
        )
        .unwrap();
    let page = collector.query_events(Some(10), None, None).unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].model.as_deref(), Some("hy4-flash"));
}
