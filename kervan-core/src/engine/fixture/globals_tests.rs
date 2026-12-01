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
//
// Concurrency note: while this test's engine is installed, EVERY
// delivered mailbox drain in the process (other tests running in
// parallel) pokes the same global queue with an unstamped notify. Pure
// dispatch counts are therefore un-pinnable; every assertion below
// counts MARKER chains — distinctive chain ids only this test mints.
// Stray pokes can only ever add fresh `trig:` fires alongside, never a
// marker fire, so marker deltas are exact.
#[tokio::test]
async fn install_and_notify_lifecycle() {
    // Fires so far recorded under chain `mark` (marker count).
    let marks =
        |d: &RecordingDispatcher, mark: &str| d.chains().iter().filter(|c| *c == mark).count();
    // Total fires across all markers (must never grow after their ticks).
    let total_marks = |d: &RecordingDispatcher| -> usize {
        ["mark-a", "mark-b", "mark-c", "sched:brief:1700"]
            .iter()
            .map(|m| marks(d, m))
            .sum()
    };

    // Pre-install notify is a silent no-op (no queue registered yet).
    notify_mailbox_delivered(None);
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

    // Wiring: a notify queues the trigger, the next tick fires it under
    // the notified chain. Two same-chain notifies coalesce into ONE fire.
    notify_mailbox_delivered(Some("mark-a"));
    notify_mailbox_delivered(Some("mark-a"));
    let now = utc(2026, 7, 14, 9, 0, 0);
    let report = handle.lock().expect("engine lock").tick(now);
    assert!(
        report.fired.contains(&"mailbox-duty".to_string()),
        "a notify must fire the mailbox trigger"
    );
    assert_eq!(
        marks(&dispatcher, "mark-a"),
        1,
        "same-chain notifies must coalesce into one fire"
    );
    // Queue already drained: a later tick must not refire the mark.
    handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(1));
    assert_eq!(
        marks(&dispatcher, "mark-a"),
        1,
        "drained queue must not refire"
    );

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
    notify_mailbox_delivered(Some("mark-b"));
    handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(2));
    assert_eq!(
        marks(&dispatcher, "mark-b"),
        1,
        "refused install must not silence the original engine's notifies"
    );

    // Drain-site wiring (issue #162): a real inbox delivery must queue
    // the trigger through this global seam — accept_inbound → enqueue →
    // drain_inbox → notify_mailbox_delivered — and carry the producing
    // run's chain id (issue #162 residual) so the fire re-enters THAT
    // chain. Proven with a router-stamped envelope so the marker is
    // unforgeable by stray unstamped drains. The sender needs Director
    // tier: the router maps plain fixture output onto the Director-gated
    // `context_handoff`.
    let sender = NodeIdentity::generate(Some("mesh-sender".to_string()));
    let receiver = NodeIdentity::generate(Some("mesh-receiver".to_string()));
    let director = MeshPeer {
        node_id: sender.node_id.clone(),
        node_urn: sender.node_urn.clone(),
        alias: "mesh-sender-director".to_string(),
        public_key_base64: sender.public_key_base64.clone(),
        trust_tier: TrustTier::Director,
        endpoints: vec!["127.0.0.1:9".to_string()],
        first_seen_at: 1,
        last_seen_at: 1,
        pinned_at: 1,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };
    let mailbox = AgentMailbox::new(receiver.clone());
    let mut stamped = MailboxEnvelope::new(
        sender.node_urn.clone(),
        receiver.node_urn.clone(),
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "note": "fixture output" }),
    );
    stamped.message_id = "drain-site-stamped".to_string();
    crate::engine::fixture::router::stamp_chain(&mut stamped, "sched:brief:1700");
    assert!(
        mailbox
            .accept_inbound(&director, &stamped.signed(&sender).expect("sign"))
            .await
            .accepted,
        "director-tier peer may deliver context_handoff"
    );
    // accept_inbound drained and notified with the stamped chain; a
    // same-chain re-notify coalesces on top of it.
    notify_mailbox_delivered(Some("sched:brief:1700"));
    let report = handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(3));
    assert!(report.fired.contains(&"mailbox-duty".to_string()));
    assert_eq!(
        marks(&dispatcher, "sched:brief:1700"),
        1,
        "the stamped delivery must fire exactly once, under the producing run's chain"
    );

    // A distinct source chain queues alongside (per-(kind, chain)
    // coalescing) and fires under its own chain.
    notify_mailbox_delivered(Some("mark-c"));
    let report = handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(4));
    assert!(report.fired.contains(&"mailbox-duty".to_string()));
    assert_eq!(marks(&dispatcher, "mark-c"), 1);

    // Empty drain must not notify (issue #162 guard): the inbox was
    // already drained by the accept, so the extra tick leaves every
    // marker count untouched — an empty drain queues nothing.
    assert!(
        mailbox.drain_inbox().await.is_empty(),
        "inbox was drained by the accepts"
    );
    handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(5));
    assert_eq!(
        total_marks(&dispatcher),
        4,
        "empty drain must not notify (no marker may fire)"
    );

    // Unstamped (external) deliveries must fire FRESH chains, never a
    // marker or fixture-provenance chain: a real unstamped drain plus
    // any stray process pokes land as fresh `trig:` chains only.
    let mut plain = MailboxEnvelope::new(
        sender.node_urn.clone(),
        receiver.node_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({ "note": "drain me" }),
    );
    plain.message_id = "drain-site-plain".to_string();
    let worker = MeshPeer {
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
    assert!(
        mailbox
            .accept_inbound(&worker, &plain.signed(&sender).expect("sign"))
            .await
            .accepted
    );
    let report = handle
        .lock()
        .expect("engine lock")
        .tick(now + chrono::Duration::minutes(6));
    assert!(
        report.fired.contains(&"mailbox-duty".to_string()),
        "the unstamped delivery must still fire the mailbox trigger"
    );
    assert_eq!(
        total_marks(&dispatcher),
        4,
        "unstamped deliveries must never fire under a marker chain"
    );
    assert!(
        dispatcher
            .chains()
            .iter()
            .any(|c| c.starts_with("trig:mailbox_delivered:")),
        "unstamped deliveries must fire fresh trigger chains"
    );
}
