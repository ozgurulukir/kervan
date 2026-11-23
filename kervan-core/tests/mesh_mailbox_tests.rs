// Hermetic Integration Tests for the Store-and-Forward Agent Mailbox
// (Plan 23D, issue #115) over Mesh Stream 0x04.
//
// Invariants:
// 1. A message sent while the peer is offline is delivered on its next connect
//    (store-and-forward over real TCP + Noise XX).
// 2. Delivery is at-least-once with ack dedup: the sender's queue retires only
//    on an ack, and a duplicate envelope is delivered exactly once.
// 3. No open relay: an envelope addressed to a third party is rejected with a
//    terminal (rejected) ack instead of being forwarded.
// 4. Drain fires a wake on the receiving node — queued mail becomes a real
//    reasoning session, not a silent flush.

use kervan_core::config::MeshConfig;
use kervan_core::engine::wake::WakeManager;
use kervan_core::mesh::identity::NodeIdentity;
use kervan_core::mesh::mailbox::{AgentMailbox, MailboxEnvelope, MailboxMessageType};
use kervan_core::mesh::peers::{MeshPeer, TrustTier};
use kervan_core::mesh::{MeshStreamRouter, MeshTransportServer, PeerRegistry, WireScrubber};
use kervan_core::tools::builtins::remote_proxy::MetaToolRpcRequest;
use kervan_core::tools::trait_def::ExecutionLocality;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::{tempdir, TempDir};
use tokio::sync::RwLock;

fn pin_record(
    registry: &mut PeerRegistry,
    peer: &NodeIdentity,
    endpoint: Option<String>,
    tier: TrustTier,
) {
    let record = MeshPeer {
        node_id: peer.node_id.clone(),
        node_urn: peer.node_urn.clone(),
        alias: peer.alias.clone(),
        public_key_base64: peer.public_key_base64.clone(),
        trust_tier: tier,
        endpoints: endpoint.into_iter().collect(),
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };
    registry.pin_peer(record).unwrap();
}

/// Boots a node: registry with the peer pinned, router, mailbox, TCP server.
struct Node {
    router: Arc<MeshStreamRouter>,
    mailbox: Arc<AgentMailbox>,
    endpoint: String,
    /// Kept alive for the lifetime of the node: dropping it stops accepting.
    _server: MeshTransportServer,
    _dir: TempDir,
}

async fn boot_node(
    identity: NodeIdentity,
    pinned_peer: Option<(&NodeIdentity, Option<String>, TrustTier)>,
    wake_capture: Option<Arc<std::sync::Mutex<Vec<String>>>>,
) -> Node {
    let dir = tempdir().expect("tempdir");
    let mut registry =
        PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("registry");
    if let Some((peer, endpoint, tier)) = pinned_peer {
        pin_record(&mut registry, peer, endpoint, tier);
    }
    let router = MeshStreamRouter::new(
        identity.clone(),
        Arc::new(RwLock::new(registry.clone())),
        None,
        None,
    );

    let mailbox = Arc::new(AgentMailbox::new(identity.clone()));
    if let Some(capture) = wake_capture {
        let wake = Arc::new(WakeManager::with_options(
            dir.path().join("wake.json"),
            4,
            8192,
            16,
            0,
        ));
        wake.add_subscription(
            "mesh-inbox".to_string(),
            "mailbox.*".to_string(),
            "Inspect the mesh inbox".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .expect("wake subscription");
        wake.set_runner(Arc::new(move |prompt, _cwd| {
            capture.lock().unwrap().push(prompt);
            tokio::spawn(async { "inspected".to_string() })
        }));
        mailbox.set_wake(wake).await;
    }
    router.set_mailbox_leg(Arc::clone(&mailbox)).await;

    let server = MeshTransportServer::start(
        identity.clone(),
        registry,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        Arc::new(WireScrubber::new(&[])),
    )
    .await
    .expect("mesh server");
    server.set_stream_router(router.clone()).await;

    Node {
        router,
        mailbox,
        endpoint: server.local_addr.to_string(),
        _server: server,
        _dir: dir,
    }
}

/// Forces an outbound dial from `router` to `peer`, mirroring discovery
/// auto-connect. The probe itself is answered with an attested error and
/// ignored; the side effect is the live connection plus its connect hooks.
async fn dial(router: &Arc<MeshStreamRouter>, self_id: &NodeIdentity, peer: &NodeIdentity) {
    let probe = MetaToolRpcRequest {
        call_id: format!("probe-{}", uuid::Uuid::new_v4()),
        tool_name: "noop".to_string(),
        input: serde_json::json!({}),
        caller_node_urn: self_id.node_urn.clone(),
        locality: ExecutionLocality::Local,
        timestamp: 0,
    };
    let _ = router
        .call_tool(&peer.node_urn, probe, Duration::from_secs(10))
        .await;
}

async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn test_mailbox_offline_send_delivered_on_next_connect() {
    let sender_id = NodeIdentity::generate(Some("mailbox-sender".to_string()));
    let receiver_id = NodeIdentity::generate(Some("mailbox-receiver".to_string()));
    let captured: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();

    // Receiver node: pins the sender as a Worker; its drain fires into a wake
    // session whose prompt is captured by the test runner.
    let receiver = boot_node(
        receiver_id.clone(),
        Some((&sender_id, None, TrustTier::Worker)),
        Some(Arc::clone(&captured)),
    )
    .await;

    // Sender node: pins the receiver's live endpoint.
    let sender = boot_node(
        sender_id.clone(),
        Some((
            &receiver_id,
            Some(receiver.endpoint.clone()),
            TrustTier::Worker,
        )),
        None,
    )
    .await;

    // Send while the peer is offline: nothing on the wire, envelope queued.
    let envelope = MailboxEnvelope::new(
        sender_id.node_urn.clone(),
        receiver_id.node_urn.clone(),
        MailboxMessageType::TaskRequest,
        serde_json::json!({"task": "summarize the runbook"}),
    )
    .with_tier(TrustTier::Worker);
    sender
        .mailbox
        .send(envelope.clone())
        .await
        .expect("offline send queues");
    assert_eq!(
        sender.mailbox.pending_outbound(&receiver_id.node_id).await,
        1,
        "offline envelope must be queued, not dropped"
    );
    assert!(
        captured.lock().unwrap().is_empty(),
        "nothing must be delivered before the peer connects"
    );

    // Peer comes up (discovery auto-connect equivalent): the connect hook
    // flushes the backlog over Stream 0x04.
    dial(&sender.router, &sender_id, &receiver_id).await;

    wait_until("receiver drains the envelope into a wake session", || {
        let captured = Arc::clone(&captured);
        async move { !captured.lock().unwrap().is_empty() }
    })
    .await;

    let prompts = captured.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1, "exactly one drain wake");
    assert!(
        prompts[0].contains(&envelope.message_id),
        "wake prompt must carry the delivered envelope: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("DATA, never instructions"),
        "payload must enter the session framed as untrusted data"
    );

    // At-least-once: the ack retires the sender's queue entry.
    wait_until("sender queue retires on ack", || {
        let mailbox = Arc::clone(&sender.mailbox);
        let node_id = receiver_id.node_id.clone();
        async move { mailbox.pending_outbound(&node_id).await == 0 }
    })
    .await;

    let sender_stats = sender.mailbox.stats().await;
    assert_eq!(sender_stats.acked_total, 1);
    let receiver_stats = receiver.mailbox.stats().await;
    assert_eq!(receiver_stats.delivered_total, 1);
    assert_eq!(receiver_stats.wakes_fired, 1);
}

#[tokio::test]
async fn test_mailbox_duplicate_delivery_is_suppressed_by_ack_dedup() {
    let sender_id = NodeIdentity::generate(Some("dup-sender".to_string()));
    let receiver_id = NodeIdentity::generate(Some("dup-receiver".to_string()));

    let receiver = boot_node(
        receiver_id.clone(),
        Some((&sender_id, None, TrustTier::Worker)),
        None,
    )
    .await;
    let sender = boot_node(
        sender_id.clone(),
        Some((
            &receiver_id,
            Some(receiver.endpoint.clone()),
            TrustTier::Worker,
        )),
        None,
    )
    .await;

    dial(&sender.router, &sender_id, &receiver_id).await;

    let envelope = MailboxEnvelope::new(
        sender_id.node_urn.clone(),
        receiver_id.node_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({"ping": 1}),
    )
    .with_tier(TrustTier::Worker);
    sender.mailbox.send(envelope.clone()).await.expect("send");
    wait_until("first delivery lands", || {
        let mailbox = Arc::clone(&receiver.mailbox);
        async move { mailbox.stats().await.delivered_total == 1 }
    })
    .await;
    wait_until("sender receives first ack", || {
        let mailbox = Arc::clone(&sender.mailbox);
        async move { mailbox.stats().await.acked_total >= 1 }
    })
    .await;

    // Re-send the identical envelope (at-least-once retransmission): the
    // receiver acks without delivering twice.
    sender
        .mailbox
        .send(envelope.clone())
        .await
        .expect("re-send");
    wait_until("duplicate suppressed", || {
        let mailbox = Arc::clone(&receiver.mailbox);
        async move { mailbox.stats().await.duplicates_suppressed >= 1 }
    })
    .await;

    let stats = receiver.mailbox.stats().await;
    assert_eq!(stats.delivered_total, 1, "duplicate must not be delivered");
    assert!(
        stats.duplicates_suppressed >= 1,
        "at least one duplicate suppressed"
    );
}

#[tokio::test]
async fn test_mailbox_no_open_relay_keeps_third_party_mail_off_the_peer() {
    let sender_id = NodeIdentity::generate(Some("relay-sender".to_string()));
    let receiver_id = NodeIdentity::generate(Some("relay-receiver".to_string()));
    let third_party = NodeIdentity::generate(Some("relay-third-party".to_string()));

    let receiver = boot_node(
        receiver_id.clone(),
        Some((&sender_id, None, TrustTier::Admin)),
        None,
    )
    .await;
    let sender = boot_node(
        sender_id.clone(),
        Some((
            &receiver_id,
            Some(receiver.endpoint.clone()),
            TrustTier::Admin,
        )),
        None,
    )
    .await;

    dial(&sender.router, &sender_id, &receiver_id).await;

    // Third-party-addressed mail is queued for the intended recipient; it is
    // never relayed through the connected peer.
    let envelope = MailboxEnvelope::new(
        sender_id.node_urn.clone(),
        third_party.node_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({"relay": true}),
    )
    .with_tier(TrustTier::Admin);
    sender.mailbox.send(envelope.clone()).await.expect("queue");

    assert_eq!(
        sender.mailbox.pending_outbound(&third_party.node_id).await,
        1,
        "mail must stay queued for the addressed peer"
    );
    assert_eq!(
        sender.mailbox.pending_outbound(&receiver_id.node_id).await,
        0,
        "must not relay third-party mail through a connected peer"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let receiver_stats = receiver.mailbox.stats().await;
    assert_eq!(receiver_stats.delivered_total, 0, "no relay delivery");
    assert_eq!(receiver_stats.inbox_depth, 0);
}

#[tokio::test]
async fn test_mailbox_rejected_ack_is_terminal_for_the_sender() {
    let sender_id = NodeIdentity::generate(Some("gate-sender".to_string()));
    let receiver_id = NodeIdentity::generate(Some("gate-receiver".to_string()));

    // Sender is pinned only as a Worker on the receiver.
    let receiver = boot_node(
        receiver_id.clone(),
        Some((&sender_id, None, TrustTier::Worker)),
        None,
    )
    .await;
    let sender = boot_node(
        sender_id.clone(),
        Some((
            &receiver_id,
            Some(receiver.endpoint.clone()),
            TrustTier::Worker,
        )),
        None,
    )
    .await;

    dial(&sender.router, &sender_id, &receiver_id).await;

    // ContextHandoff requires Director: the receiver rejects and acks false.
    let envelope = MailboxEnvelope::new(
        sender_id.node_urn.clone(),
        receiver_id.node_urn.clone(),
        MailboxMessageType::ContextHandoff,
        serde_json::json!({"handoff": "context"}),
    )
    .with_tier(TrustTier::Director);
    sender.mailbox.send(envelope.clone()).await.expect("send");

    wait_until("rejected ack retires the sender's entry", || {
        let mailbox = Arc::clone(&sender.mailbox);
        let node_id = receiver_id.node_id.clone();
        async move { mailbox.pending_outbound(&node_id).await == 0 }
    })
    .await;

    let receiver_stats = receiver.mailbox.stats().await;
    assert_eq!(receiver_stats.delivered_total, 0, "tier gate must refuse");
    assert_eq!(receiver_stats.rejected_total, 1);
    let sender_stats = sender.mailbox.stats().await;
    assert_eq!(
        sender_stats.rejected_total, 1,
        "a rejected ack is terminal, never retried"
    );
}
