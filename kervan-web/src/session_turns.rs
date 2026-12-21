//! Per-shared-session turn state that outlives WebSocket connections (#651).
//!
//! Ported from `gateways/web/src/sessionTurns.ts`. The registry is the
//! authoritative record of a run in flight, of a terminal observed while no tab
//! was attached, and of the extra stream taps reattached tabs subscribe to.
//! Every lock guard is dropped before any sink is called — no guard crosses a
//! callback or an await.

use crate::sink::MessageSink;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum TurnOutcome {
    Result,
    Error,
}

impl TurnOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Result => "result",
            Self::Error => "error",
        }
    }
}

/// The terminal stream event types, or `None` for everything else.
pub fn terminal_stream_type(event_type: Option<&str>) -> Option<TurnOutcome> {
    match event_type {
        Some("result") => Some(TurnOutcome::Result),
        Some("error") => Some(TurnOutcome::Error),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnAttachView {
    /// A run THIS gateway dispatched is in flight — the only claim the
    /// registry can make without asking the daemon (#741).
    pub active: bool,
    /// How the last run ended while detached; consumed by the read.
    pub outcome: Option<TurnOutcome>,
}

#[derive(Default)]
struct TurnRecord {
    pending: i64,
    outcome: Option<TurnOutcome>,
    sinks: Vec<(u64, Arc<dyn MessageSink>)>,
}

#[derive(Default)]
struct State {
    records: HashMap<String, TurnRecord>,
    next_id: u64,
}

#[derive(Clone, Default)]
pub struct SessionTurnRegistry {
    state: Arc<Mutex<State>>,
}
impl SessionTurnRegistry {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn record(&self, session: &str) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        state.records.entry(session.to_owned()).or_default();
        state
    }

    /// Mark a run in flight; a newer run supersedes an unreported outcome.
    pub fn begin(&self, session: &str) {
        let mut state = self.record(session);
        let record = state.records.get_mut(session).expect("entry created");
        record.pending += 1;
        record.outcome = None;
    }

    /// Mark a dispatch settled. When the last one drains, its taps are released
    /// so a LATER run never leaks into a tab that attached for this one.
    pub fn end(&self, session: &str) {
        let mut state = self.lock();
        let Some(record) = state.records.get_mut(session) else {
            return;
        };
        if record.pending <= 0 {
            return;
        }
        record.pending -= 1;
        if record.pending == 0 {
            record.sinks.clear();
        }
    }

    /// Drop every stream tap for a session (the observer gave up).
    pub fn release_sinks(&self, session: &str) {
        let mut state = self.lock();
        if let Some(record) = state.records.get_mut(session) {
            record.sinks.clear();
        }
    }

    /// The terminal stream event was observed. Only when the owning tab is
    /// gone does the outcome survive for the next init.
    pub fn record_terminal(&self, session: &str, outcome: TurnOutcome, detached: bool) {
        let mut state = self.record(session);
        let record = state.records.get_mut(session).expect("entry created");
        record.outcome = detached.then_some(outcome);
    }

    /// Server view for a tab (re)attaching. The outcome is consumed by the read:
    /// exactly one attach learns how a detached run ended. Never invents a
    /// record for a session this process has never served.
    pub fn attach_view(&self, session: &str) -> TurnAttachView {
        let mut state = self.lock();
        let Some(record) = state.records.get_mut(session) else {
            return TurnAttachView {
                active: false,
                outcome: None,
            };
        };
        let view = TurnAttachView {
            active: record.pending > 0,
            outcome: record.outcome,
        };
        record.outcome = None;
        view
    }

    /// Non-consuming read: is a run this gateway dispatched in flight?
    pub fn is_active(&self, session: &str) -> bool {
        self.lock()
            .records
            .get(session)
            .is_some_and(|record| record.pending > 0)
    }

    /// Subscribe an extra sink to the session's live run stream. The tap lives
    /// until the run settles or the subscription is dropped.
    pub fn subscribe(&self, session: &str, sink: Arc<dyn MessageSink>) -> Subscription {
        let mut state = self.lock();
        let id = state.next_id;
        state.next_id += 1;
        state
            .records
            .entry(session.to_owned())
            .or_default()
            .sinks
            .push((id, sink));
        Subscription {
            state: Arc::clone(&self.state),
            id,
            session: session.to_owned(),
        }
    }

    /// Forward a frame to every subscribed sink. Sinks are cloned out under
    /// the lock, then called with no guard held.
    pub fn broadcast(&self, session: &str, frame: &str) {
        let sinks = {
            let state = self.lock();
            state
                .records
                .get(session)
                .map(|record| record.sinks.clone())
                .unwrap_or_default()
        };
        for (_, sink) in sinks {
            sink.send(frame);
        }
    }
}
/// An unsubscribe handle; dropping it removes the tap.
pub struct Subscription {
    state: Arc<Mutex<State>>,
    id: u64,
    session: String,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(record) = state.records.get_mut(&self.session) {
            record.sinks.retain(|(id, _)| *id != self.id);
        }
    }
}

#[cfg(test)]
#[path = "session_turns_tests.rs"]
mod tests;
