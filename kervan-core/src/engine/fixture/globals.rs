//! Process-global fixture engine handle + trigger producers (24D D1c-ii).
//!
//! The engine lives behind a process-global Arc so non-engine code (mailbox
//! delivery, wake subscriptions) can hand it trigger events without a
//! reference to it. Producers only ever touch `TRIGGER_QUEUE`; `ENGINE` is
//! drained by the tick loop's owner.

use super::engine::{FixtureEngine, QueuedTrigger};
use super::spec::TriggerSpec;
use std::sync::atomic::Ordering::SeqCst;

static ENGINE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<FixtureEngine>>> =
    std::sync::OnceLock::new();
static TRIGGER_QUEUE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<Vec<QueuedTrigger>>>> =
    std::sync::OnceLock::new();
static ENGINE_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Installs the process-global fixture engine. First install wins and returns
/// `Some(handle)`; a duplicate install logs a warning and returns `None`,
/// leaving the original engine (and its enabled flag and queue) untouched.
pub fn install_engine(
    engine: FixtureEngine,
) -> Option<std::sync::Arc<std::sync::Mutex<FixtureEngine>>> {
    let queue = engine.trigger_queue_arc();
    let enabled = engine.is_enabled();
    match ENGINE.set(std::sync::Arc::new(std::sync::Mutex::new(engine))) {
        Err(_) => {
            crate::log_lifecycle!(
                warn,
                "[fixture] WARNING: engine already installed; new install ignored"
            );
            None
        }
        Ok(()) => {
            // Publish the flag only on a successful install: a refused
            // duplicate must not clobber the original engine's state.
            ENGINE_ENABLED.store(enabled, SeqCst);
            let _ = TRIGGER_QUEUE.set(queue);
            ENGINE.get().cloned()
        }
    }
}

/// Mailbox-delivered hook: queues a `TriggerSpec::MailboxDelivered` event for
/// the next tick. Never blocks on dispatch — it is queue-only behind a µs-scale
/// mutex and returns even while the engine is mid-run. Wired at the drain
/// site: `AgentMailbox::drain_inbox` calls this whenever a drain delivers at
/// least one envelope (issue #162), so `mailbox-duty`-style specs fire on
/// real mail; the daemon's startup tick loop owns the `install_engine` side.
///
/// `chain` is the delivered batch's fixture provenance (see
/// `router::fixture_chain_from_delivered`): `Some(id)` makes the tick re-enter
/// the producing run's governance chain so the hop breaker bounds
/// fixture→fixture loops; `None` (external mail) fires a fresh chain. Entries
/// coalesce on the `(trigger, chain)` pair.
pub fn notify_mailbox_delivered(chain: Option<&str>) {
    if !ENGINE_ENABLED.load(SeqCst) {
        return;
    }
    let Some(q) = TRIGGER_QUEUE.get() else {
        return;
    };
    let entry = QueuedTrigger {
        trigger: TriggerSpec::MailboxDelivered,
        chain: chain.map(str::to_string),
    };
    if let Ok(mut v) = q.lock() {
        if !v.contains(&entry) {
            v.push(entry);
        }
    }
}

#[cfg(test)]
#[path = "globals_tests.rs"]
mod tests;
