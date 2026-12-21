//! The turn half of a socket's init handshake (#651, #741).
//!
//! Ported from `gateways/web/src/turnInit.ts`. Resolving is synchronous: the
//! caller awaits the daemon probe first, then calls this and sends the init
//! reply without yielding, so no stream frame can land in the gap.

use crate::orphan_turn::{
    spawn_orphan_watch, SettleMessages, WatchDeps, WatchHandle, ORPHAN_SETTLE_MESSAGES,
};
use crate::session_turns::{SessionTurnRegistry, Subscription, TurnOutcome};
use crate::sink::MessageSink;
use std::future::Future;
use std::sync::Arc;

pub struct TurnInitDeps<F, L> {
    pub turns: Arc<SessionTurnRegistry>,
    pub session_id: String,
    /// The daemon probe, already awaited by the caller.
    pub daemon_busy: Option<bool>,
    pub send: Arc<dyn MessageSink>,
    pub is_live: L,
    /// Re-ask the daemon (used by the orphan watch).
    pub probe: F,
    pub warn: Arc<dyn Fn(&str) + Send + Sync>,
    pub messages: SettleMessages,
}

impl<F, L> TurnInitDeps<F, L> {
    pub fn new(
        turns: Arc<SessionTurnRegistry>,
        session_id: String,
        daemon_busy: Option<bool>,
        send: Arc<dyn MessageSink>,
        is_live: L,
        probe: F,
        warn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            turns,
            session_id,
            daemon_busy,
            send,
            is_live,
            probe,
            warn,
            messages: ORPHAN_SETTLE_MESSAGES,
        }
    }
}

pub struct TurnInit {
    /// `None` = unknown: omit the field, let the browser keep its guess.
    pub active: Option<bool>,
    pub outcome: Option<TurnOutcome>,
    subscription: Option<Subscription>,
    watch: Option<WatchHandle>,
}

impl TurnInit {
    /// Release the tap and stop any orphan watch.
    pub fn stop(mut self) {
        self.subscription.take();
        if let Some(watch) = self.watch.take() {
            watch.stop();
        }
    }
}

pub fn resolve_turn_init<F, Fut, L>(deps: TurnInitDeps<F, L>) -> TurnInit
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Option<bool>> + Send + 'static,
    L: Fn() -> bool + Send + 'static,
{
    let view = deps.turns.attach_view(&deps.session_id);
    // A run this gateway dispatched is the freshest answer and wins. Anything
    // else is not a claim about the daemon's submitter lock, so the probe
    // decides; `None` there stays unknown.
    let active = if view.active {
        Some(true)
    } else {
        deps.daemon_busy
    };
    let mut subscription = None;
    let mut watch = None;
    if view.active {
        subscription = Some(
            deps.turns
                .subscribe(&deps.session_id, Arc::clone(&deps.send)),
        );
    }
    if !view.active && active == Some(true) {
        (deps.warn)(&format!(
            "[web] reattached onto a run this process never saw (session={}); watching the daemon for its end",
            deps.session_id
        ));
        let mut deps_watch = WatchDeps::new(deps.probe, Arc::clone(&deps.send), deps.is_live);
        deps_watch.messages = deps.messages;
        watch = Some(spawn_orphan_watch(deps_watch));
    }
    TurnInit {
        active,
        outcome: view.outcome,
        subscription,
        watch,
    }
}

#[cfg(test)]
#[path = "turn_init_tests.rs"]
mod tests;
