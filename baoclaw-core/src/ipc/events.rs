use serde_json::Value;

use crate::engine::query_engine::EngineEvent;
use crate::ipc::protocol::JsonRpcNotification;

/// Convert an EngineEvent to a JSON-RPC notification for the "stream/event" method.
pub fn engine_event_to_notification(event: &EngineEvent) -> JsonRpcNotification {
    JsonRpcNotification::new(
        "stream/event",
        serde_json::to_value(event).unwrap_or(Value::Null),
    )
}

/// Serialize an EngineEvent into `stream/event` params, optionally stamping
/// the id of the client whose run produced it.
///
/// The stamp is additive (`client_id` on the params object): existing clients
/// ignore unknown JSON fields, so the frozen TUI keeps working. Receivers use
/// the stamp to answer "is this event mine?" — a connected client's own turn
/// is tagged with its id, foreign IPC-client runs carry a different id, and
/// background runs (cron/wake/team) stay untagged.
pub fn engine_event_params_with_owner(event: &EngineEvent, owner: Option<u64>) -> Value {
    let mut params = serde_json::to_value(event).unwrap_or(Value::Null);
    if let (Some(owner), Some(obj)) = (owner, params.as_object_mut()) {
        obj.insert("client_id".to_string(), Value::from(owner));
    }
    params
}

/// Send an EngineEvent stamped with the owning client's id (see
/// [`engine_event_params_with_owner`]). The turn drain uses this for the
/// direct write to the submitting client so the gateway can verify that
/// every accumulated event really belongs to its own run. Pass `None` only
/// for genuinely unowned producers — clients treat untagged stream events
/// as not-theirs.
pub async fn send_engine_event_owned(
    writer: &mut crate::ipc::server::IpcWriter,
    event: &EngineEvent,
    owner: Option<u64>,
) -> std::io::Result<()> {
    let notif = engine_event_to_notification(event);
    let params = engine_event_params_with_owner(event, owner);
    writer.send_notification(&notif.method, params).await
}

/// Convert a TeamEvent to a JSON-RPC notification.
pub fn team_event_to_notification(
    event: &crate::engine::team::events::TeamEvent,
) -> JsonRpcNotification {
    JsonRpcNotification::new(event.method_name(), event.to_params())
}

/// Helper to send a TeamEvent over a connection's write half.
pub async fn send_team_event(
    writer: &mut crate::ipc::server::IpcWriter,
    event: &crate::engine::team::events::TeamEvent,
) -> std::io::Result<()> {
    writer
        .send_notification(event.method_name(), event.to_params())
        .await
}

/// Convert a CatalogEventRecord to a JSON-RPC notification for "catalog/event".
pub fn catalog_event_to_notification(
    event: &crate::engine::catalog::events::CatalogEventRecord,
) -> JsonRpcNotification {
    JsonRpcNotification::new(
        "catalog/event",
        serde_json::to_value(event).unwrap_or(Value::Null),
    )
}

/// Helper to send a CatalogEventRecord over a connection's write half.
pub async fn send_catalog_event(
    writer: &mut crate::ipc::server::IpcWriter,
    event: &crate::engine::catalog::events::CatalogEventRecord,
) -> std::io::Result<()> {
    let notif = catalog_event_to_notification(event);
    let params = serde_json::to_value(&notif.params).unwrap_or(Value::Null);
    writer.send_notification(&notif.method, params).await
}

/// Convert a CatalogEventEnvelope to a JSON-RPC notification for "catalog/fleetEvent".
pub fn fleet_event_to_notification(
    event: &crate::engine::catalog::event_bus::CatalogEventEnvelope,
) -> JsonRpcNotification {
    JsonRpcNotification::new(
        "catalog/fleetEvent",
        serde_json::to_value(event).unwrap_or(Value::Null),
    )
}

/// Helper to send a CatalogEventEnvelope over a connection's write half.
pub async fn send_fleet_event(
    writer: &mut crate::ipc::server::IpcWriter,
    event: &crate::engine::catalog::event_bus::CatalogEventEnvelope,
) -> std::io::Result<()> {
    let notif = fleet_event_to_notification(event);
    let params = serde_json::to_value(&notif.params).unwrap_or(Value::Null);
    writer.send_notification(&notif.method, params).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::query_engine::{EngineError, QueryResult, QueryStatus, EMPTY_USAGE};
    use serde_json::json;

    // --- engine_event_to_notification tests ---

    #[test]
    fn test_assistant_chunk_notification_method() {
        let event = EngineEvent::AssistantChunk {
            content: "Hello".to_string(),
            tool_use_id: None,
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.jsonrpc, "2.0");
    }

    #[test]
    fn test_assistant_chunk_notification_params() {
        let event = EngineEvent::AssistantChunk {
            content: "Hello world".to_string(),
            tool_use_id: None,
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.params["type"], "assistant_chunk");
        assert_eq!(notif.params["content"], "Hello world");
    }

    #[test]
    fn test_tool_use_notification() {
        let event = EngineEvent::ToolUse {
            tool_name: "Bash".to_string(),
            input: json!({"command": "ls -la"}),
            tool_use_id: "tu_001".to_string(),
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.params["type"], "tool_use");
        assert_eq!(notif.params["tool_name"], "Bash");
        assert_eq!(notif.params["input"]["command"], "ls -la");
        assert_eq!(notif.params["tool_use_id"], "tu_001");
    }

    #[test]
    fn test_tool_result_notification() {
        let event = EngineEvent::ToolResult {
            tool_use_id: "tu_002".to_string(),
            output: json!({"stdout": "file.txt\n"}),
            is_error: false,
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.params["type"], "tool_result");
        assert_eq!(notif.params["tool_use_id"], "tu_002");
        assert!(!notif.params["is_error"].as_bool().unwrap());
    }

    #[test]
    fn test_tool_result_error_notification() {
        let event = EngineEvent::ToolResult {
            tool_use_id: "tu_003".to_string(),
            output: json!({"error": "command not found"}),
            is_error: true,
        };
        let notif = engine_event_to_notification(&event);
        assert!(notif.params["is_error"].as_bool().unwrap());
    }

    #[test]
    fn test_permission_request_notification() {
        let event = EngineEvent::PermissionRequest {
            tool_name: "FileWrite".to_string(),
            input: json!({"path": "/tmp/test.txt", "content": "hello"}),
            tool_use_id: "tu_004".to_string(),
            ask_timeout_secs: 300,
            target_path: Some("/tmp/test.txt".to_string()),
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.params["type"], "permission_request");
        assert_eq!(notif.params["tool_name"], "FileWrite");
        assert_eq!(notif.params["ask_timeout_secs"], 300);
        assert_eq!(notif.params["target_path"], "/tmp/test.txt");
    }

    #[test]
    fn test_progress_notification() {
        let event = EngineEvent::Progress {
            tool_use_id: "tu_005".to_string(),
            data: json!({"percent": 75}),
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.params["type"], "progress");
        assert_eq!(notif.params["data"]["percent"], 75);
    }

    #[test]
    fn test_state_update_notification() {
        let event = EngineEvent::StateUpdate {
            patch: json!({"path": "/tasks/b12345678", "op": "replace"}),
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.params["type"], "state_update");
    }

    #[test]
    fn test_result_notification() {
        let event = EngineEvent::Result(QueryResult {
            error: None,
            status: QueryStatus::Complete,
            text: Some("Done!".to_string()),
            stop_reason: Some("end_turn".to_string()),
            total_cost_usd: 0.01,
            usage: EMPTY_USAGE,
            num_turns: 2,
            duration_ms: 3000,
        });
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.params["type"], "result");
        assert_eq!(notif.params["status"], "complete");
        assert_eq!(notif.params["text"], "Done!");
        assert_eq!(notif.params["num_turns"], 2);
    }

    #[test]
    fn test_error_notification() {
        let event = EngineEvent::Error(EngineError {
            code: "rate_limit".to_string(),
            message: "Too many requests".to_string(),
            details: Some(json!({"retry_after": 30})),
        });
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.method, "stream/event");
        assert_eq!(notif.params["type"], "error");
        assert_eq!(notif.params["code"], "rate_limit");
        assert_eq!(notif.params["message"], "Too many requests");
        assert_eq!(notif.params["details"]["retry_after"], 30);
    }

    // --- assistant_chunk with tool_use_id ---

    #[test]
    fn test_assistant_chunk_with_tool_use_id() {
        let event = EngineEvent::AssistantChunk {
            content: "partial".to_string(),
            tool_use_id: Some("tu_100".to_string()),
        };
        let notif = engine_event_to_notification(&event);
        assert_eq!(notif.params["tool_use_id"], "tu_100");
    }

    #[test]
    fn test_team_event_notification() {
        let event = crate::engine::team::events::TeamEvent::WaveStarted {
            team_id: "team_1".to_string(),
            wave_index: 1,
            agent_ids: vec!["agent_1".to_string(), "agent_2".to_string()],
        };
        let notif = team_event_to_notification(&event);
        assert_eq!(notif.method, "team/wave_started");
        assert_eq!(notif.params["type"], "wave_started");
        assert_eq!(notif.params["team_id"], "team_1");
        assert_eq!(notif.params["wave_index"], 1);
    }

    #[test]
    fn test_catalog_event_notification() {
        let record = crate::engine::catalog::events::CatalogEventRecord {
            seq: 42,
            stream_id: "urn:baoclaw:doc:test".to_string(),
            version: 1,
            event_type: "catalog.entry_created".to_string(),
            schema_ver: 1,
            payload: "{}".to_string(),
            causation_id: None,
            correlation_id: Some("corr_1".to_string()),
            recorded_at: "2026-10-05T00:00:00Z".to_string(),
        };
        let notif = catalog_event_to_notification(&record);
        assert_eq!(notif.method, "catalog/event");
        assert_eq!(notif.params["seq"], 42);
        assert_eq!(notif.params["stream_id"], "urn:baoclaw:doc:test");
        assert_eq!(notif.params["event_type"], "catalog.entry_created");
        assert_eq!(notif.params["correlation_id"], "corr_1");
    }

    #[test]
    fn test_fleet_event_notification() {
        let envelope = crate::engine::catalog::event_bus::CatalogEventEnvelope {
            seq: 101,
            timestamp: 1234567890,
            source_project: "shared-sdk".to_string(),
            urn: Some("urn:baoclaw:artifact:shared-sdk:types.d.ts".to_string()),
            event: crate::engine::catalog::store::CatalogEvent::EntryInvalidated {
                urn: "urn:baoclaw:artifact:shared-sdk:types.d.ts".to_string(),
                reason: "Contract update".to_string(),
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };
        let notif = fleet_event_to_notification(&envelope);
        assert_eq!(notif.method, "catalog/fleetEvent");
        assert_eq!(notif.params["seq"], 101);
        assert_eq!(notif.params["source_project"], "shared-sdk");
        assert_eq!(
            notif.params["urn"],
            "urn:baoclaw:artifact:shared-sdk:types.d.ts"
        );
        assert_eq!(notif.params["event"]["type"], "entry_invalidated");
    }
    // --- engine_event_params_with_owner tests (audit F4) ---

    #[test]
    fn test_params_with_owner_stamps_client_id() {
        let event = EngineEvent::AssistantChunk {
            content: "x".to_string(),
            tool_use_id: None,
        };
        let params = engine_event_params_with_owner(&event, Some(7));
        assert_eq!(params["client_id"], 7);
        assert_eq!(params["type"], "assistant_chunk");
        assert_eq!(params["content"], "x");
    }

    #[test]
    fn test_params_without_owner_omits_client_id() {
        let event = EngineEvent::AssistantChunk {
            content: "x".to_string(),
            tool_use_id: None,
        };
        let params = engine_event_params_with_owner(&event, None);
        assert!(params.get("client_id").is_none());
        assert_eq!(params["type"], "assistant_chunk");
    }
}
