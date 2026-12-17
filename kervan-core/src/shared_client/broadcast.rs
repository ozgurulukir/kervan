use crate::{ClientId, SharedSession};
use kervan_core::engine::query_engine::{EngineError, EngineEvent};
use kervan_core::ipc::events::{engine_event_params_with_owner, engine_event_to_notification};
use kervan_core::ipc::server::IpcWriter;
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;

pub(crate) fn spawn_shared_broadcast(
    writer: Arc<TokioMutex<IpcWriter>>,
    session: Arc<SharedSession>,
    client_id: ClientId,
    mut rx: tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok((event, owner)) => {
                    if matches!(event, EngineEvent::Result(_) | EngineEvent::Error(_))
                        && session.take_terminal_handoff(client_id).await
                    {
                        continue;
                    }
                    if session.is_active_submitter(client_id).await {
                        continue;
                    }
                    let notif = engine_event_to_notification(&event);
                    // Stamp with owning client id so gateways drop other runs' events.
                    let params = engine_event_params_with_owner(&event, owner);
                    let mut conn_guard = writer.lock().await;
                    let sent = conn_guard.send_notification(&notif.method, params).await;
                    let failed = sent.is_err();
                    super::rpc_errors::report_send("broadcast stream event", sent);
                    if failed {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        client_id = client_id,
                        "Shared client {} lagged by {} events",
                        client_id,
                        n
                    );
                    let lag_event = EngineEvent::Error(EngineError {
                        code: "STREAM_LAGGED".to_string(),
                        message: format!("Stream observer lagged by {} events", n),
                        details: None,
                    });
                    let params = engine_event_params_with_owner(&lag_event, None);
                    let mut conn_guard = writer.lock().await;
                    let sent = conn_guard.send_notification("stream/event", params).await;
                    let failed = sent.is_err();
                    super::rpc_errors::report_send("broadcast lagged event", sent);
                    if failed {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::api::protocol::ApiClientConfig;
    use kervan_core::api::unified::UnifiedClient as Unified;
    use kervan_core::engine::query_engine::{
        EngineServices, MicroCompactConfig, QueryEngine, QueryEngineConfig, ThinkingConfig,
    };
    use kervan_core::ipc::server::IpcServer;
    use tempfile::tempdir;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn lagged_observer_receives_stream_lagged_error_event() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("lag.sock");
        let server = IpcServer::bind(&sock).await.unwrap();
        let client = kervan_core::platform::ipc::connect(&sock).await.unwrap();
        let conn = server.accept().await.unwrap();
        let (_reader, writer) = conn.into_split();

        let engine = QueryEngine::new(QueryEngineConfig {
            cwd: dir.path().to_path_buf(),
            tool_registry: None,
            tools: vec![],
            excluded_tools: vec![],
            api_client: Arc::new(Unified::new_anthropic(ApiClientConfig {
                api_key: "k".into(),
                base_url: None,
                max_retries: None,
                api_path: None,
            })),
            model: "m".into(),
            thinking_config: ThinkingConfig::Disabled,
            max_turns: None,
            max_budget_usd: None,
            custom_system_prompt: None,
            append_system_prompt: None,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 1,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            parent_turn_id: None,
            max_tokens: 1024,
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
        });
        let session = Arc::new(SharedSession::new(engine, 2));
        let (tx, rx) = tokio::sync::broadcast::channel(2);
        let handle = spawn_shared_broadcast(writer, session, 99, rx);

        // Overflow capacity 2 with 4 events so receiver observes Lagged(2)
        for i in 0..4 {
            let _ = tx.send((
                EngineEvent::AssistantChunk {
                    content: format!("c{i}"),
                    tool_use_id: None,
                },
                Some(1),
            ));
        }
        drop(tx);

        let mut lines = BufReader::new(client).lines();
        let first = lines.next_line().await.unwrap().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(parsed["method"], "stream/event");
        assert_eq!(parsed["params"]["type"], "error");
        assert_eq!(parsed["params"]["code"], "STREAM_LAGGED");

        let _ = handle.await;
    }
}
