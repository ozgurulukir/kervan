//! Shared state of one live WebSocket connection.
//!
//! Cloned into the browser-message tasks so a streaming turn never blocks the
//! notification loop; locks are always dropped before sending or awaiting.

use crate::commands::GatewaySessionState;
use crate::control_channel::ControlChannel;
use crate::data_channel::DataMsg;
use crate::ipc_stream::IpcHandle;
use crate::orphan_turn::{daemon_turn_state, DaemonTurnState, WatchHandle};
use crate::permission_gate::PendingPermissionTracker;
use crate::session_turns::SessionTurnRegistry;
use crate::sink::MessageSink;
use crate::stream_ownership::PendingTurnTracker;
use crate::turn_init::TurnInit;
use crate::ws_frames::to_string;
use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

#[derive(Debug, Clone)]
pub(crate) enum ServerFrame {
    Text(String),
    Pong(Vec<u8>),
    Close(u16, String),
    Shutdown,
}

#[derive(Clone)]
pub(crate) struct TextSink {
    tx: mpsc::UnboundedSender<ServerFrame>,
}

impl TextSink {
    pub(crate) fn new(tx: mpsc::UnboundedSender<ServerFrame>) -> Self {
        Self { tx }
    }
}

impl MessageSink for TextSink {
    fn send(&self, text: &str) {
        let _ = self.tx.send(ServerFrame::Text(text.to_owned()));
    }
}

#[derive(Default)]
pub(crate) struct TurnHooks {
    init: Option<TurnInit>,
    watches: Vec<WatchHandle>,
}

#[derive(Clone)]
pub(crate) struct Connection {
    pub(crate) ipc: IpcHandle,
    pub(crate) control: ControlChannel,
    pub(crate) out: mpsc::UnboundedSender<ServerFrame>,
    pub(crate) sink: Arc<dyn MessageSink>,
    pub(crate) shared_session: String,
    pub(crate) turns: Arc<SessionTurnRegistry>,
    pub(crate) pending: PendingTurnTracker,
    pub(crate) permissions: Arc<Mutex<PendingPermissionTracker>>,
    pub(crate) session_state: Arc<Mutex<GatewaySessionState>>,
    pub(crate) turn_key: Arc<Mutex<String>>,
    pub(crate) run_key: Arc<Mutex<String>>,
    pub(crate) own_client_id: Arc<AtomicI64>,
    pub(crate) live: Arc<AtomicBool>,
    pub(crate) hooks: Arc<Mutex<TurnHooks>>,
    pub(crate) wake: Arc<Notify>,
    pub(crate) data_tx: mpsc::UnboundedSender<DataMsg>,
    pub(crate) data_close: mpsc::UnboundedSender<()>,
    pub(crate) warn: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Connection {
    pub(crate) fn send_text(&self, text: String) {
        let _ = self.out.send(ServerFrame::Text(text));
    }

    pub(crate) fn send_json<T: Serialize>(&self, value: &T) {
        self.send_text(to_string(value));
    }

    pub(crate) fn send_value(&self, value: &Value) {
        self.send_text(serde_json::to_string(value).unwrap_or_default());
    }

    pub(crate) fn send_close(&self, code: u16, reason: &str) {
        let _ = self.out.send(ServerFrame::Close(code, reason.to_owned()));
    }

    pub(crate) fn warn(&self, message: &str) {
        (self.warn)(message);
    }

    pub(crate) fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    pub(crate) fn current_turn_key(&self) -> String {
        self.turn_key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn current_run_key(&self) -> String {
        self.run_key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn client_id(&self) -> i64 {
        self.own_client_id.load(Ordering::SeqCst)
    }

    pub(crate) fn stop_hooks(&self) {
        let (init, watches) = {
            let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            (guard.init.take(), std::mem::take(&mut guard.watches))
        };
        if let Some(init) = init {
            init.stop();
        }
        for watch in watches {
            watch.stop();
        }
    }

    pub(crate) fn set_turn_init(&self, init: TurnInit) {
        let previous = {
            let mut guard = self.hooks.lock().unwrap_or_else(|e| e.into_inner());
            guard.init.replace(init)
        };
        if let Some(previous) = previous {
            previous.stop();
        }
    }

    pub(crate) fn add_watch(&self, watch: WatchHandle) {
        self.hooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watches
            .push(watch);
    }

    pub(crate) fn begin_run(&self) -> String {
        self.stop_hooks();
        self.pending.begin();
        let key = self.current_turn_key();
        *self.run_key.lock().unwrap_or_else(|e| e.into_inner()) = key.clone();
        self.turns.begin(&key);
        key
    }

    pub(crate) fn end_run(&self, key: &str) {
        self.pending.end();
        self.turns.end(key);
        self.wake.notify_one();
    }
}

/// Bounded daemon turn-state probe (`session.info`); a timeout or failure is
/// `None`, never read as idle.
pub(crate) const TURN_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) async fn probe_turn_state(ipc: &IpcHandle) -> DaemonTurnState {
    match ipc
        .request("session.info", Value::Null, Some(TURN_PROBE_TIMEOUT))
        .await
    {
        Ok(value) => daemon_turn_state(Some(&value)),
        Err(_) => daemon_turn_state(None),
    }
}
