//! Orphan-turn watch (#741).
//!
//! Ported from `gateways/web/src/orphanTurn.ts`. A gateway that restarted
//! mid-turn has no owner connection and no stream to watch, so it asks the
//! daemon instead and synthesizes the terminal the tab is waiting for. A
//! `None` answer means "unknown" and must never be read as idle.

use crate::sink::MessageSink;
use crate::ws_frames::{to_string, StreamFrame};
use serde_json::Value;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

pub const JSONRPC_SESSION_BUSY: i32 = -32001;
pub const ORPHAN_POLL_MS: u64 = 2_000;
pub const ORPHAN_CAP_MS: u64 = 10 * 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonTurnState {
    /// `None` = could not ask (older daemon or dead socket), never idle.
    pub busy: Option<bool>,
    pub session_id: Option<String>,
}

/// Parse a `session.info` result. `None` input covers a failed or bounded probe.
pub fn daemon_turn_state(info: Option<&Value>) -> DaemonTurnState {
    let object = info.filter(|value| value.is_object());
    DaemonTurnState {
        busy: object
            .and_then(|value| value.get("turn_busy"))
            .and_then(Value::as_bool),
        session_id: object
            .and_then(|value| value.get("session_id"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
    }
}

/// The daemon's one-submitter refusal. Prose is only a fallback for a reworded
/// upstream — misreading it as a plain failure leaves the tab unlocked.
pub fn is_busy_refusal(code: Option<i32>, message: &str) -> bool {
    code == Some(JSONRPC_SESSION_BUSY) || message.to_ascii_lowercase().contains("session busy")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettleMessages {
    pub lost_code: &'static str,
    pub lost_message: &'static str,
    pub cap_code: &'static str,
    pub cap_message: &'static str,
}

pub const ORPHAN_SETTLE_MESSAGES: SettleMessages = SettleMessages {
    lost_code: "orphan_turn_lost",
    lost_message:
        "The turn finished while the gateway was restarting; its output was not observed.",
    cap_code: "orphan_turn_cap",
    cap_message: "The gateway lost this turn when it restarted and has stopped watching it.",
};

pub const BUSY_SETTLE_MESSAGES: SettleMessages = SettleMessages {
    lost_code: "turn_over",
    lost_message: "The turn that was blocking this session is over — you can send now.",
    cap_code: "turn_over_cap",
    cap_message:
        "The gateway stopped watching the turn that was blocking this session; send again to retry.",
};

/// The JSON terminal the tab's existing error handler settles on.
pub fn orphan_terminal(message: &str, code: &str) -> String {
    to_string(&StreamFrame::terminal(code, message))
}

pub struct WatchDeps<F, L> {
    pub poll: F,
    pub send: Arc<dyn MessageSink>,
    pub is_live: L,
    pub interval_ms: u64,
    pub cap_ms: u64,
    pub messages: SettleMessages,
    pub stop: Arc<AtomicBool>,
}

impl<F, L> WatchDeps<F, L> {
    pub fn new(poll: F, send: Arc<dyn MessageSink>, is_live: L) -> Self {
        Self {
            poll,
            send,
            is_live,
            interval_ms: ORPHAN_POLL_MS,
            cap_ms: ORPHAN_CAP_MS,
            messages: ORPHAN_SETTLE_MESSAGES,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Run the watch until it settles, the tab goes away, or it is stopped. The
/// caller may `tokio::spawn` this; `stop()` is the cancellation seam.
pub async fn watch_orphan_turn<F, Fut, L>(mut deps: WatchDeps<F, L>)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<bool>>,
    L: Fn() -> bool,
{
    let started = Instant::now();
    loop {
        if deps.stop.load(Ordering::SeqCst) || !(deps.is_live)() {
            return;
        }
        if started.elapsed() >= Duration::from_millis(deps.cap_ms) {
            let (code, message) = (deps.messages.cap_code, deps.messages.cap_message);
            deps.send.send(&orphan_terminal(message, code));
            return;
        }
        let busy = (deps.poll)().await;
        if deps.stop.load(Ordering::SeqCst) {
            return;
        }
        if busy == Some(false) {
            let (code, message) = (deps.messages.lost_code, deps.messages.lost_message);
            deps.send.send(&orphan_terminal(message, code));
            return;
        }
        tokio::time::sleep(Duration::from_millis(deps.interval_ms)).await;
    }
}

/// A cancellation handle for a spawned watch.
#[derive(Clone)]
pub struct WatchHandle {
    stop: Arc<AtomicBool>,
}

impl WatchHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn spawn_orphan_watch<F, Fut, L>(deps: WatchDeps<F, L>) -> WatchHandle
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<bool>> + Send + 'static,
    L: Fn() -> bool + Send + 'static,
{
    let handle = WatchHandle {
        stop: Arc::clone(&deps.stop),
    };
    tokio::spawn(watch_orphan_turn(deps));
    handle
}

#[cfg(test)]
#[path = "orphan_turn_tests.rs"]
mod tests;
