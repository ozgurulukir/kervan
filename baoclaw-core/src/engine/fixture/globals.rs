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
/// mutex and returns even while the engine is mid-run. Wired at the drain
/// site: `AgentMailbox::drain_inbox` calls this whenever a drain delivers at
/// least one envelope (issue #162), so `mailbox-duty`-style specs fire on
/// real mail; the daemon's startup tick loop owns the `install_engine` side.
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
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::mailbox::{AgentMailbox, MailboxEnvelope, MailboxMessageType};
    use crate::mesh::peers::{MeshPeer, TrustTier};

    // process-global: sole installer test. `install_engine` is
    // first-install-wins per process and cargo runs test threads in
    // parallel, so ALL install-dependent coverage — including the
    // drain-site notify wiring (issue #162) — lives in this one serialized
    // test. Drain-site coverage belongs here rather than in mailbox.rs for
    // exactly that reason: a second installer test would race this one for
    // the OnceLock.
    #[tokio::test]
    async fn install_and_notify_lifecycle() {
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

        // Drain-site wiring (issue #162): a real inbox delivery must queue
        // the trigger through this global seam. accept_inbound → enqueue →
        // drain_inbox → notify_mailbox_delivered. The queue is empty here
        // (every earlier notify was ticked), so dispatch counts are exact.
        let sender = NodeIdentity::generate(Some("mesh-sender".to_string()));
        let receiver = NodeIdentity::generate(Some("mesh-receiver".to_string()));
        let peer = MeshPeer {
            node_id: sender.node_id.clone(),
            node_urn: sender.node_urn.clone(),
            alias: sender.alias.clone(),
            public_key_base64: sender.public_key_base64.clone(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["127.0.0.1:9".to_string()],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };
        let mailbox = AgentMailbox::new(receiver.clone());
        let mut first_mail = MailboxEnvelope::new(
            sender.node_urn.clone(),
            receiver.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "note": "drain me" }),
        );
        first_mail.message_id = "drain-site-1".to_string();
        let mut second_mail = MailboxEnvelope::new(
            sender.node_urn.clone(),
            receiver.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "note": "drain me too" }),
        );
        second_mail.message_id = "drain-site-2".to_string();
        assert!(
            mailbox
                .accept_inbound(&peer, &first_mail.signed(&sender).expect("sign"))
                .await
                .accepted
        );
        assert!(
            mailbox
                .accept_inbound(&peer, &second_mail.signed(&sender).expect("sign"))
                .await
                .accepted
        );
        // Two delivered drains queued the trigger twice; coalescing must
        // fire mailbox-duty exactly once on the next tick.
        let report = handle
            .lock()
            .expect("engine lock")
            .tick(now + chrono::Duration::minutes(3));
        assert_eq!(
            report.fired,
            vec!["mailbox-duty".to_string()],
            "delivered drains must fire the mailbox trigger"
        );
        assert_eq!(
            dispatcher.count(),
            3,
            "two delivered drains between ticks must coalesce into one fire"
        );

        // A drain with nothing delivered must not notify: the queue is
        // drained, so the next tick fires nothing.
        assert!(
            mailbox.drain_inbox().await.is_empty(),
            "inbox was drained by the accepts"
        );
        let report = handle
            .lock()
            .expect("engine lock")
            .tick(now + chrono::Duration::minutes(4));
        assert!(report.fired.is_empty(), "empty drain must not notify");
        assert_eq!(dispatcher.count(), 3);
    }
}
