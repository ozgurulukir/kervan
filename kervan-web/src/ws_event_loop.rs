//! WebSocket writer task, inbound loop and daemon-notification routing.
//!
//! The loop never awaits an IPC request itself: action handlers run in spawned
//! tasks, so `stream/event` notifications keep flowing to the browser while a
//! `submitMessage` RPC is parked waiting for its turn to finish.

use crate::detached_observer::{DETACHED_CAP_CODE, DETACHED_CAP_MESSAGE, DETACHED_TURN_CAP_MS};
use crate::ipc_stream::{IpcSession, SessionEvent};
use crate::session_turns::terminal_stream_type;
use crate::shutdown::Shutdown;
use crate::stream_ownership::may_forward_terminal_event;
use crate::ws_actions::handle_text;
use crate::ws_conn::{probe_turn_state, Connection, ServerFrame};
use crate::ws_frames::{to_string, DataFrame, ErrorFrame, StreamFrame};
use crate::ws_gateway::{RESTART_CLOSE_CODE, RESTART_REASON};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use kervan_core::ipc::protocol::JsonRpcNotification;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

const TEAM_EVENT_METHODS: &[&str] = &[
    "team/started",
    "team/wave_started",
    "team/agent_progress",
    "team/agent_completed",
    "team/wave_paused",
    "team/wave_completed",
    "team/artifact_saved",
    "team/artifact_conflict",
    "team/error",
    "team/completed",
];

pub(crate) async fn run(
    socket: WebSocket,
    mut session: IpcSession,
    conn: Connection,
    out_rx: mpsc::UnboundedReceiver<ServerFrame>,
    mut shutdown: Shutdown,
) {
    let (mut sink, mut stream) = socket.split();
    let writer = tokio::spawn(async move {
        let mut out_rx = out_rx;
        while let Some(frame) = out_rx.recv().await {
            match frame {
                ServerFrame::Text(text) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                ServerFrame::Pong(data) => {
                    if sink.send(Message::Pong(data.into())).await.is_err() {
                        break;
                    }
                }
                ServerFrame::Close(code, reason) => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: reason.into(),
                        })))
                        .await;
                    break;
                }
                ServerFrame::Shutdown => break,
            }
        }
        let _ = sink.close().await;
        drop(sink);
    });

    let mut events = session.take_events();
    let mut event_closed = false;
    let mut socket_open = true;
    let mut disconnected = false;
    let mut cap_deadline: Option<Instant> = None;

    loop {
        let cap_wait = async {
            match cap_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = shutdown.wait() => {
                if socket_open {
                    conn.send_close(RESTART_CLOSE_CODE, RESTART_REASON);
                    socket_open = false;
                }
                mark_disconnected(&conn, &mut disconnected, &mut cap_deadline);
                if !conn.pending.has_pending() {
                    break;
                }
            }
            incoming = stream.next(), if socket_open => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let conn = conn.clone();
                    let text = text.to_string();
                    tokio::spawn(async move { handle_text(conn, &text).await; });
                }
                Some(Ok(Message::Ping(data))) => {
                    let _ = conn.out.send(ServerFrame::Pong(data.to_vec()));
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    socket_open = false;
                    mark_disconnected(&conn, &mut disconnected, &mut cap_deadline);
                    if !conn.pending.has_pending() {
                        break;
                    }
                }
                _ => {}
            },
            event = events.recv(), if !event_closed => match event {
                Some(SessionEvent::Notification(notification)) => {
                    route_notification(&conn, notification);
                }
                Some(SessionEvent::Disconnected) | None => {
                    event_closed = true;
                    if socket_open {
                        conn.send_json(&ErrorFrame::new("Daemon disconnected; see gateway log."));
                        conn.send_close(1000, "");
                        socket_open = false;
                    }
                    mark_disconnected(&conn, &mut disconnected, &mut cap_deadline);
                    if !conn.pending.has_pending() {
                        break;
                    }
                }
            },
            _ = conn.wake.notified() => {
                if disconnected && !conn.pending.has_pending() {
                    break;
                }
            }
            _ = cap_wait => {
                let key = conn.current_run_key();
                let terminal = to_string(&StreamFrame::terminal(
                    DETACHED_CAP_CODE,
                    DETACHED_CAP_MESSAGE,
                ));
                conn.turns.broadcast(&key, &terminal);
                conn.turns.release_sinks(&key);
                break;
            }
        }
    }

    conn.live.store(false, Ordering::SeqCst);
    conn.stop_hooks();
    let _ = conn.data_close.send(());
    let _ = conn.out.send(ServerFrame::Shutdown);
    drop(conn);
    session.close();
    let writer_abort = writer.abort_handle();
    if tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .is_err()
    {
        writer_abort.abort();
    }
}

fn mark_disconnected(
    conn: &Connection,
    disconnected: &mut bool,
    cap_deadline: &mut Option<Instant>,
) {
    conn.live.store(false, Ordering::SeqCst);
    conn.stop_hooks();
    let _ = conn.data_close.send(());
    if !*disconnected && conn.pending.has_pending() {
        *cap_deadline = Some(Instant::now() + Duration::from_millis(DETACHED_TURN_CAP_MS));
    }
    *disconnected = true;
}

fn is_own_stream_event(params: &Value, own_client_id: i64) -> bool {
    params
        .as_object()
        .and_then(|object| object.get("client_id"))
        .and_then(Value::as_i64)
        == Some(own_client_id)
}

pub(crate) fn route_notification(conn: &Connection, notification: JsonRpcNotification) {
    let params = notification.params;
    match notification.method.as_str() {
        "stream/event" => handle_stream_event(conn, params),
        "client_id_changed" => {
            if let Some(next) = params.get("client_id").and_then(Value::as_i64) {
                conn.own_client_id.store(next, Ordering::SeqCst);
                let ipc = conn.ipc.clone();
                let turn_key = conn.turn_key.clone();
                tokio::spawn(async move {
                    let state = probe_turn_state(&ipc).await;
                    if let Some(session_id) = state.session_id {
                        *turn_key.lock().unwrap_or_else(|e| e.into_inner()) = session_id;
                    } else {
                        tracing::warn!(
                            "[web] could not re-key this connection after a project switch; its turn record stays on the previous session"
                        );
                    }
                });
            }
        }
        "catalog/event" => {
            conn.send_json(&json!({ "type": "catalogEvent", "data": params }));
        }
        method if TEAM_EVENT_METHODS.contains(&method) => {
            conn.send_json(&json!({
                "type": "teamEvent",
                "method": method,
                "data": params,
            }));
        }
        _ => {}
    }
}

fn handle_stream_event(conn: &Connection, params: Value) {
    let own_client_id = conn.client_id();
    if !is_own_stream_event(&params, own_client_id) {
        return;
    }
    if params.get("type").and_then(Value::as_str) == Some("permission_request") {
        let tool_use_id = params
            .get("tool_use_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let tool_name = params
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        conn.permissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(tool_use_id, tool_name);
    }
    if !may_forward_terminal_event(&params, Some(own_client_id), conn.pending.has_pending()) {
        tracing::info!(
            "[ownership] dropped terminal stream event with no in-flight turn (client_id={own_client_id})"
        );
        return;
    }
    if let Some(terminal) = terminal_stream_type(params.get("type").and_then(Value::as_str)) {
        if conn.pending.has_pending() {
            let key = conn.current_run_key();
            conn.turns.record_terminal(&key, terminal, !conn.is_live());
        }
    }
    let frame = to_string(&DataFrame::new("stream", params));
    if conn.is_live() {
        conn.send_text(frame.clone());
    }
    let key = conn.current_run_key();
    conn.turns.broadcast(&key, &frame);
}
