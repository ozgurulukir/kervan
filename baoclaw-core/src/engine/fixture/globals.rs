//! Process-global fixture engine handle + trigger producers (24D D1c-ii).
//!
//! The engine lives behind a process-global Arc so non-engine code (mailbox
//! delivery, wake subscriptions) can hand it trigger events without a
//! reference to it. Producers only ever touch `TRIGGER_QUEUE`; `ENGINE` is
//! drained by the tick loop's owner.

use super::engine::FixtureEngine;
use super::spec::TriggerSpec;
use std::sync::atomic::Ordering::SeqCst;

static ENGINE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<FixtureEngine>>> =
    std::sync::OnceLock::new();
static TRIGGER_QUEUE: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<Vec<TriggerSpec>>>> =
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
            eprintln!("[fixture] WARNING: engine already installed; new install ignored");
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
/// mutex and returns even while the engine is mid-run. Drain-site wiring is
/// deferred: D1c-ii startup calls `install_engine`; the mailbox.rs call site is
/// a follow-up slice.
pub fn notify_mailbox_delivered() {
    if !ENGINE_ENABLED.load(SeqCst) {
        return;
    }
    let Some(q) = TRIGGER_QUEUE.get() else {
        return;
    };
    if let Ok(mut v) = q.lock() {
        if !v.contains(&TriggerSpec::MailboxDelivered) {
            v.push(TriggerSpec::MailboxDelivered);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::engine::test_support::*;
    use super::*;

    // process-global: sole installer test.
    #[test]
    fn install_and_notify_lifecycle() {
        // Pre-install notify is a silent no-op (no queue registered yet).
        notify_mailbox_delivered();
        let dir = temp_state_dir("install-notify");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[triggered_spec(
                "mailbox-duty",
                TriggerSpec::MailboxDelivered,
            )],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let handle = install_engine(engine).expect("first install wins");
        notify_mailbox_delivered();
        let now = utc(2026, 7, 14, 9, 0, 0);
        handle.lock().expect("engine lock").tick(now);
        assert_eq!(dispatcher.count(), 1);
        // Queue already drained: a later tick must not refire.
        handle
            .lock()
            .expect("engine lock")
            .tick(now + chrono::Duration::minutes(1));
        assert_eq!(dispatcher.count(), 1, "drained queue must not refire");
        // A duplicate DISABLED install is refused AND must not clobber the
        // original engine's enabled flag: the notify path keeps working for
        // the installed engine.
        let second = engine_with(
            &[],
            std::sync::Arc::new(RecordingDispatcher::new()),
            temp_state_dir("install-second").join(".state.json"),
        );
        assert!(!second.is_enabled(), "second engine starts disabled");
        assert!(install_engine(second).is_none());
        notify_mailbox_delivered();
        handle
            .lock()
            .expect("engine lock")
            .tick(now + chrono::Duration::minutes(2));
        assert_eq!(
            dispatcher.count(),
            2,
            "refused install must not silence the original engine's notifies"
        );
    }
}
