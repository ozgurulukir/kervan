//! Browser WebSocket action handlers (submit, compact, RPC, mailbox, SmartUI,
//! permissions). Each runs in a spawned task so the connection loop keeps
//! draining daemon stream notifications while a turn is in flight.

use crate::attachments::sanitize_attachments;
use crate::command_dispatch;
use crate::commands::{handle_slash_command, is_slash_command, SlashContext};
use crate::data_channel::DataMsg;
use crate::form_channel::handle_form_action;
use crate::ipc_stream::{IpcHandle, DEFAULT_TIMEOUT};

use crate::permission_gate::{derive_permission_rule, is_permission_decision};
use crate::ws_actions_support::{arm_busy_settle, compact_error_message, send_submit_rejected};
use crate::ws_conn::Connection;
use crate::ws_dispatch::{handle_mailbox_action, handle_rpc_action};
use crate::ws_frames::{to_string, ErrorFrame};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

pub(crate) async fn handle_text(conn: Connection, text: &str) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            conn.send_json(&ErrorFrame::new("malformed frame"));
            return;
        }
    };
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let outcome = match action.as_str() {
        "submit" => handle_submit(conn.clone(), &value).await,
        "abort" => handle_abort(conn.clone()).await,
        "compact" => handle_compact(conn.clone()).await,
        "rpc" => handle_rpc(conn.clone(), &value).await,
        "mailbox" => handle_mailbox(conn.clone(), &value).await,
        "data" => {
            let _ = conn.data_tx.send(DataMsg::from_value(&value));
            Ok(())
        }
        "form" => handle_form(conn.clone(), value.clone()),
        "permission" => handle_permission(conn.clone(), &value).await,
        _ => {
            conn.send_text(to_string(&ErrorFrame::new(format!(
                "Unknown action: {action}"
            ))));
            Ok(())
        }
    };
    if let Err(error) = outcome {
        conn.warn(&format!("[web] message handler failed: {error}"));
        conn.send_json(&ErrorFrame::new("Internal error; see gateway log."));
    }
}

async fn handle_submit(conn: Connection, value: &Value) -> Result<(), String> {
    let prompt = value
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if is_slash_command(&prompt) {
        let mut state = conn
            .session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let input_ipc = conn.ipc.clone();
        let input_control = conn.control.clone();
        let send_conn = conn.clone();
        let close_conn = conn.clone();
        let session_id = conn.shared_session.clone();
        let handled = handle_slash_command(
            SlashContext {
                prompt: &prompt,
                session_id: &session_id,
                session_state: &mut state,
                is_private_chat: true,
            },
            move |input| async move {
                command_dispatch::dispatch(&input_ipc, &input_control, &input).await
            },
            move |frame| send_conn.sink.send(frame),
            move |code, reason| close_conn.send_close(code, reason),
        )
        .await;
        if handled {
            *conn.session_state.lock().unwrap_or_else(|e| e.into_inner()) = state;
            return Ok(());
        }
    }
    let mut params = json!({ "prompt": prompt });
    if let Some(attachments) = value.get("attachments").and_then(sanitize_attachments) {
        params["attachments"] = json!(attachments);
    }
    let run_key = conn.begin_run();
    let result = conn.ipc.request("submitMessage", params, None).await;
    match result {
        Ok(result) => conn.send_json(&json!({ "type": "submitDone", "data": result })),
        Err(error) => {
            send_submit_rejected(&conn, &error);
            if error.is_busy_refusal() {
                arm_busy_settle(&conn);
            }
        }
    }
    conn.end_run(&run_key);
    Ok(())
}

async fn handle_abort(conn: Connection) -> Result<(), String> {
    conn.stop_hooks();
    conn.control
        .request("abort", Value::Null)
        .await
        .map_err(|error| error.to_string())?;
    conn.send_json(&json!({ "type": "abortDone" }));
    Ok(())
}

async fn handle_compact(conn: Connection) -> Result<(), String> {
    let run_key = conn.begin_run();
    let outcome = conn.ipc.request("compact", Value::Null, None).await;
    conn.end_run(&run_key);
    match outcome {
        Ok(result) => conn.send_json(&json!({ "type": "compactDone", "data": result })),
        Err(error) => {
            conn.warn(&format!("[web] compact failed: {error}"));
            conn.send_json(&json!({
                "type": "compactError",
                "message": compact_error_message(&error),
            }));
        }
    }
    Ok(())
}

async fn handle_rpc(conn: Connection, value: &Value) -> Result<(), String> {
    let method = value.get("method").cloned().unwrap_or(Value::Null);
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let ipc = conn.ipc.clone();
    let frame = handle_rpc_action(
        &method,
        &params,
        move |name, sanitized| {
            let ipc = ipc.clone();
            let name = name.to_owned();
            async move {
                ipc.request(
                    &name,
                    sanitized.unwrap_or(Value::Null),
                    Some(DEFAULT_TIMEOUT),
                )
                .await
                .map_err(|error| error.to_string())
            }
        },
        conn.warn.as_ref(),
    )
    .await;
    conn.send_text(frame);
    Ok(())
}

async fn handle_mailbox(conn: Connection, value: &Value) -> Result<(), String> {
    let method = value.get("method").cloned().unwrap_or(Value::Null);
    let params = value.get("params");
    let ipc = conn.ipc.clone();
    let frame = handle_mailbox_action(
        &method,
        params,
        move |name, sanitized| {
            let ipc = ipc.clone();
            let name = name.to_owned();
            async move {
                ipc.request(&name, sanitized.unwrap_or(Value::Null), None)
                    .await
                    .map_err(|error| error.to_string())
            }
        },
        conn.warn.as_ref(),
    )
    .await;
    conn.send_text(frame);
    Ok(())
}

fn handle_form(conn: Connection, value: Value) -> Result<(), String> {
    let sink = conn.sink.clone();
    let ipc: IpcHandle = conn.ipc.clone();
    let run_key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let begin_conn = conn.clone();
    let begin_key = Arc::clone(&run_key);
    let end_conn = conn.clone();
    handle_form_action(
        sink,
        &value,
        move |prompt| {
            let ipc = ipc.clone();
            async move {
                ipc.request("submitMessage", json!({ "prompt": prompt }), None)
                    .await
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
        },
        move || {
            let key = begin_conn.begin_run();
            *begin_key.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        },
        move || {
            let stored = run_key.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(key) = stored {
                end_conn.end_run(&key);
            }
        },
    );
    Ok(())
}

async fn handle_permission(conn: Connection, value: &Value) -> Result<(), String> {
    let tool_use_id = value
        .get("tool_use_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let decision = value.get("decision").and_then(Value::as_str).unwrap_or("");
    if tool_use_id.is_empty() || !is_permission_decision(decision) {
        conn.send_json(&ErrorFrame::new("Malformed permission decision"));
        return Ok(());
    }
    let mut params = json!({ "tool_use_id": tool_use_id, "decision": decision });
    if decision == "allow_always" {
        let pending = conn
            .permissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(tool_use_id);
        let Some(tool_name) = pending else {
            conn.warn(
                "[web-auth] refused allow_always without a daemon pending ask (tool_use_id redacted)",
            );
            conn.send_json(&ErrorFrame::new(
                "No pending permission request for this tool_use_id; durable allow refused",
            ));
            return Ok(());
        };
        let Some(rule) = derive_permission_rule(&tool_name) else {
            conn.warn(
                "[web-auth] refused allow_always because tool name is ineligible for a durable rule",
            );
            conn.send_json(&ErrorFrame::new(
                "Cannot save durable allow rule because the tool name is invalid or too long; durable allow refused",
            ));
            return Ok(());
        };
        params["rule"] = json!(rule);
    }
    conn.control
        .request("permissionResponse", params)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}
