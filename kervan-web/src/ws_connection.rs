//! Connection setup for `/ws`: workspace/session admission, daemon discovery,
//! `initialize` handshake, trust-card routing and the browser init frame.

use crate::data_channel::{resolve_data_root, DataMsg};
use crate::discovery::{discover_daemons, select_newest, DaemonInfo};
use crate::http_handlers::GatewayState;
use crate::ipc_stream::{IpcSession, DEFAULT_TIMEOUT};
use crate::permission_gate::PendingPermissionTracker;
use crate::shutdown::Shutdown;
use crate::sink::MessageSink;
use crate::stream_ownership::PendingTurnTracker;
use crate::trust_card::{DaemonConfigLogger, InitInfo};
use crate::turn_init::{resolve_turn_init, TurnInitDeps};
use crate::ws_conn::{probe_turn_state, Connection, ServerFrame, TextSink, TurnHooks};
use crate::ws_event_loop;
use crate::ws_frames::{to_string, ErrorFrame, InitData, InitFrame};
use crate::ws_reject::{admit_cwd, refuse, Refusal};
use crate::ws_trust;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use axum::http::Uri;
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

fn query_param(uri: &Uri, name: &str) -> Option<String> {
    uri.query().unwrap_or("").split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (crate::session_cookie::percent_decode(key)? == name)
            .then(|| crate::session_cookie::percent_decode(value).unwrap_or_default())
    })
}

async fn send_close(socket: &mut WebSocket, code: u16, reason: &str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

pub(crate) async fn send_refusal(
    socket: &mut WebSocket,
    frame: String,
    close: crate::ws_reject::CloseIntent,
) {
    let _ = socket.send(Message::Text(frame.into())).await;
    send_close(socket, close.code, &close.reason).await;
}

pub(crate) async fn fail_init(socket: &mut WebSocket, message: &str) {
    let _ = socket
        .send(Message::Text(to_string(&ErrorFrame::new(message)).into()))
        .await;
    send_close(socket, 1000, "").await;
}

fn daemon_none(socket: &mut WebSocket) -> impl std::future::Future<Output = ()> + '_ {
    fail_init(
        socket,
        "No Kervan daemon found. Start one first with: kervan",
    )
}

fn daemon_from_discovery() -> Option<DaemonInfo> {
    let legacy = kervan_core::platform::paths::socket_dir();
    let daemons = discover_daemons(Some(&legacy));
    select_newest(&daemons).cloned()
}

pub(crate) async fn serve(
    mut socket: WebSocket,
    state: Arc<GatewayState>,
    shutdown: Shutdown,
    uri: Uri,
) {
    let process_cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let requested_session = query_param(&uri, "session");
    if let Some(requested) = requested_session.as_deref() {
        if !requested.is_empty() && requested != "home" {
            let (frame, close) = refuse(
                &state.auth_log,
                &format!("session:{requested}"),
                Refusal::SESSION,
            );
            send_refusal(&mut socket, frame, close).await;
            return;
        }
    }
    let query_cwd = query_param(&uri, "cwd");
    let requested_cwd = query_cwd.as_deref().unwrap_or(&process_cwd);
    let ws_cwd = match admit_cwd(&state.auth_log, requested_cwd, &state.allowed_roots) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err((frame, close)) => {
            send_refusal(&mut socket, frame, close).await;
            return;
        }
    };
    let is_home = requested_session.as_deref() == Some("home") || query_cwd.is_none();
    let shared_session = if is_home { "home" } else { "web" }.to_owned();

    let Some(daemon) = daemon_from_discovery() else {
        tracing::error!("No Kervan daemon found");
        daemon_none(&mut socket).await;
        return;
    };
    let init_params = json!({
        "cwd": ws_cwd,
        "settings": {},
        "protocol_version": "1",
        "shared_session_id": shared_session,
    });
    let conn_slot: Arc<std::sync::OnceLock<Connection>> = Arc::new(std::sync::OnceLock::new());
    let handler_slot = Arc::clone(&conn_slot);
    let notification_handler: crate::ipc_stream::NotificationHandler =
        Arc::new(move |notification| {
            if let Some(conn) = handler_slot.get() {
                crate::ws_event_loop::route_notification(conn, notification);
            }
        });
    let session = match IpcSession::connect_with_handler(
        Path::new(&daemon.socket),
        Some(notification_handler),
    )
    .await
    {
        Ok(session) => session,
        Err(error) => {
            tracing::error!("[web] IPC connect failed: {error}");
            fail_init(&mut socket, "Failed to connect to daemon; see gateway log.").await;
            return;
        }
    };
    let ipc = session.handle();
    let init_result = match ipc
        .request("initialize", init_params.clone(), Some(DEFAULT_TIMEOUT))
        .await
    {
        Ok(result) => result,
        Err(error) => {
            ws_trust::handle_init_error(
                &mut socket,
                &state,
                &daemon.socket,
                &ws_cwd,
                &shared_session,
                error,
            )
            .await;
            session.close();
            return;
        }
    };
    let Some(own_client_id) = init_result.get("client_id").and_then(Value::as_i64) else {
        let (frame, close) = refuse(
            &state.auth_log,
            "daemon:client_id",
            Refusal::DAEMON_INCOMPATIBLE,
        );
        send_refusal(&mut socket, frame, close).await;
        session.close();
        return;
    };
    let init_session_id = init_result
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let probe = probe_turn_state(&ipc).await;
    let turn_key = init_session_id
        .or_else(|| probe.session_id.clone())
        .unwrap_or_else(|| format!("{ws_cwd}\0{shared_session}"));
    let init_info = InitInfo {
        config_path: init_result
            .get("config_path")
            .and_then(Value::as_str)
            .map(str::to_owned),
        kervan_home: init_result
            .get("kervan_home")
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    let gateway_home =
        kervan_core::brand_home::home_opt().map(|path| path.to_string_lossy().into_owned());
    DaemonConfigLogger::new(cfg!(windows)).log(
        &init_info,
        gateway_home.as_deref(),
        &mut ws_trust::TraceDiagnostics,
    );

    let live = Arc::new(AtomicBool::new(true));
    let turns = Arc::clone(&state.turns);
    let daemon_busy = if turns.is_active(&turn_key) {
        None
    } else {
        probe.busy
    };
    let (out_tx, out_rx) = mpsc::unbounded_channel::<ServerFrame>();
    let sink: Arc<dyn MessageSink> = Arc::new(TextSink::new(out_tx.clone()));
    let warn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|message| tracing::warn!("{message}"));
    let control = crate::control_channel::ControlChannel::attach(
        Path::new(&daemon.socket),
        init_params,
        ipc.clone(),
    )
    .await;
    let probe_ipc = ipc.clone();
    let is_live = Arc::clone(&live);
    let turn_init = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        turn_key.clone(),
        daemon_busy,
        Arc::clone(&sink),
        move || is_live.load(Ordering::SeqCst),
        move || {
            let ipc = probe_ipc.clone();
            async move { probe_turn_state(&ipc).await.busy }
        },
        Arc::clone(&warn),
    ));
    let (data_tx, data_rx) = mpsc::unbounded_channel::<DataMsg>();
    let (data_close_tx, data_close_rx) = mpsc::unbounded_channel::<()>();
    let data_root = resolve_data_root();
    tokio::spawn(crate::ws_data_actor::run(
        data_root,
        Arc::clone(&sink),
        data_rx,
        data_close_rx,
    ));
    let conn = Connection {
        ipc,
        control,
        out: out_tx,
        sink,
        shared_session: shared_session.clone(),
        turns: Arc::clone(&turns),
        pending: PendingTurnTracker::default(),
        permissions: Arc::new(Mutex::new(PendingPermissionTracker::default())),
        session_state: Arc::new(Mutex::new(crate::commands::GatewaySessionState::new(
            shared_session,
        ))),
        turn_key: Arc::new(Mutex::new(turn_key.clone())),
        run_key: Arc::new(Mutex::new(turn_key)),
        own_client_id: Arc::new(AtomicI64::new(own_client_id)),
        live,
        hooks: Arc::new(Mutex::new(TurnHooks::default())),
        wake: Arc::new(tokio::sync::Notify::new()),
        data_tx,
        data_close: data_close_tx,
        warn,
    };

    let _ = conn_slot.set(conn.clone());
    let mut daemon_fields = init_result.as_object().cloned().unwrap_or_else(Map::new);
    daemon_fields.remove("turn_active");
    daemon_fields.remove("turn_outcome");
    let init_frame = InitFrame::new(
        InitData {
            daemon_fields,
            turn_active: turn_init.active,
            turn_outcome: turn_init.outcome,
        },
        ws_cwd,
        u32::try_from(daemon.pid).unwrap_or(0),
    );
    if socket
        .send(Message::Text(to_string(&init_frame).into()))
        .await
        .is_err()
    {
        turn_init.stop();
        session.close();
        return;
    }
    conn.set_turn_init(turn_init);
    ws_event_loop::run(socket, session, conn, out_rx, shutdown).await;
}

#[cfg(test)]
#[path = "ws_connection_tests.rs"]
mod tests;
