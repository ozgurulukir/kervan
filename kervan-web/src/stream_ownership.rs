//! Web-gateway stream guards on top of the shared ownership gate.
//!
//! Ported from `gateways/web/src/streamOwnership.ts`. A terminal stream event
//! may only reach a tab that actually has a run in flight; the in-flight
//! counter is a counter (not a boolean) because two RPCs can overlap when the
//! daemon rejects a second action as "session busy".

use serde_json::Value;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

/// Response guard for terminal `result` / `error` stream events.
///
/// A legacy daemon with no client id (`None`) keeps unconditional forwarding.
/// Daemon invariant: the terminal is written to the submitting connection
/// BEFORE the RPC response, so the counter is still positive when it arrives.
pub fn may_forward_terminal_event(
    params: &Value,
    own_client_id: Option<i64>,
    has_pending_turn: bool,
) -> bool {
    if own_client_id.is_none() || has_pending_turn {
        return true;
    }
    let event_type = params.get("type").and_then(Value::as_str);
    event_type != Some("result") && event_type != Some("error")
}

#[derive(Clone, Debug, Default)]
pub struct PendingTurnTracker {
    count: Arc<AtomicI64>,
}

impl PendingTurnTracker {
    pub fn begin(&self) {
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    pub fn end(&self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn has_pending(&self) -> bool {
        self.count.load(Ordering::SeqCst) > 0
    }
}

#[cfg(test)]
#[path = "stream_ownership_tests.rs"]
mod tests;
