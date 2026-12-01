// Distributed Fleet Event Bus Bridge (Plan 23C)
//
// Invariant: Multiplexed mesh event tunnel extending FleetEventBus across hosts.
// Prevents broadcast storms via origin tagging, hop limit (MAX_HOPS=3), and LRU dedup.
// Zero-disk-write isolation: foreign events strictly update in-memory caches and reactive projections.

use super::dedup::DedupRingBuffer;
use super::framing::{MeshFrame, MeshFrameType, EVENT_BUS_STREAM_ID, MAX_HOPS};
use super::identity::NodeIdentity;
use super::noise::NoiseSession;
use super::peers::PeerRegistry;
use super::sync::{EventCatchupSync, EventSyncRequest, EventSyncResponse};
use super::wire_scrubber::WireScrubber;
use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::event_bus::{CatalogEventEnvelope, FleetEventBus};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex, Notify, RwLock};

/// Default history retention for catch-up synchronization (2,048 events).
pub const DEFAULT_HISTORY_CAPACITY: usize = 2048;

/// Negotiation criteria for selective cross-host event subscription.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct MeshSubscriptionFilter {
    pub projects: Vec<String>,   // Subscribed project slugs (or ["*"] for all)
    pub categories: Vec<String>, // ["artifact", "decision", "schema"]
    pub urn_prefixes: Vec<String>, // ["urn:kervan:artifact:core:"]
}

impl MeshSubscriptionFilter {
    /// Filter matching all events without restriction.
    pub fn all() -> Self {
        Self {
            projects: vec!["*".to_string()],
            categories: Vec::new(),
            urn_prefixes: Vec::new(),
        }
    }

    /// Evaluates whether an event envelope matches this subscription filter.
    pub fn matches(&self, envelope: &CatalogEventEnvelope) -> bool {
        // 1. Project filtering
        if !self.projects.is_empty()
            && !self.projects.contains(&"*".to_string())
            && !self
                .projects
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&envelope.source_project))
        {
            return false;
        }

        // 2. URN prefix filtering
        if !self.urn_prefixes.is_empty() {
            match &envelope.urn {
                Some(urn) => {
                    if !self.urn_prefixes.iter().any(|pfx| urn.starts_with(pfx)) {
                        return false;
                    }
                }
                None => return false,
            }
        }

        // 3. Category filtering
        if !self.categories.is_empty() {
            if let Some(ref urn) = envelope.urn {
                if let Ok((cat, _, _)) = IndexEntry::parse_urn(urn) {
                    let cat_str = cat.to_string();
                    if !self
                        .categories
                        .iter()
                        .any(|c| c.eq_ignore_ascii_case(&cat_str))
                    {
                        return false;
                    }
                } else {
                    return false;
                }
            } else {
                return false;
            }
        }

        true
    }
}

/// Active connection state for a peer attached to the event bridge.
pub struct ActivePeerBridge {
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub session: Arc<NoiseSession>,
    pub filter: MeshSubscriptionFilter,
    pub last_seen_seq: AtomicU64,
    pub tx: mpsc::Sender<MeshFrame>,
}

/// Cross-host event bridge forwarding local events to peers and ingesting remote events.
pub struct MeshEventBridge {
    identity: NodeIdentity,
    fleet_bus: Arc<FleetEventBus>,
    peer_registry: Arc<RwLock<PeerRegistry>>,
    dedup: Arc<Mutex<DedupRingBuffer>>,
    peers: Arc<RwLock<HashMap<String, ActivePeerBridge>>>,
    history: Arc<RwLock<VecDeque<CatalogEventEnvelope>>>,
    history_capacity: usize,
    forwarded_count: AtomicU64,
    received_count: AtomicU64,
    wire_scrubber: RwLock<Option<Arc<WireScrubber>>>,
    shutdown_notify: Arc<Notify>,
}

impl MeshEventBridge {
    /// Starts the mesh event bridge listening to the local FleetEventBus.
    pub fn start(
        identity: NodeIdentity,
        fleet_bus: Arc<FleetEventBus>,
        peer_registry: Arc<RwLock<PeerRegistry>>,
    ) -> Arc<Self> {
        fleet_bus.set_node_urn(&identity.node_urn);

        let bridge = Arc::new(Self {
            identity: identity.clone(),
            fleet_bus: fleet_bus.clone(),
            peer_registry,
            dedup: Arc::new(Mutex::new(DedupRingBuffer::default())),
            peers: Arc::new(RwLock::new(HashMap::new())),
            history: Arc::new(RwLock::new(VecDeque::with_capacity(
                DEFAULT_HISTORY_CAPACITY,
            ))),
            history_capacity: DEFAULT_HISTORY_CAPACITY,
            forwarded_count: AtomicU64::new(0),
            received_count: AtomicU64::new(0),
            wire_scrubber: RwLock::new(None),
            shutdown_notify: Arc::new(Notify::new()),
        });

        // Spawn local FleetEventBus broadcast subscriber
        let b_bridge = bridge.clone();
        let mut rx = fleet_bus.subscribe();

        tokio::spawn(async move {
            let s_notify = b_bridge.shutdown_notify.clone();
            loop {
                tokio::select! {
                    _ = s_notify.notified() => break,
                    res = rx.recv() => {
                        match res {
                            Ok(envelope) => {
                                b_bridge.forward_local_event(envelope).await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                crate::log_lifecycle!(
                                    warn,
                                    "[mesh-bridge] FleetEventBus receiver lagged by {n} events"
                                );
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });

        bridge
    }

    /// Installs the egress wire scrubber applied to outbound Stream 0x03
    /// frames before encryption (#746).
    pub async fn set_wire_scrubber(&self, scrubber: Arc<WireScrubber>) {
        *self.wire_scrubber.write().await = Some(scrubber);
    }

    /// Scrubs (when a wire scrubber is installed), reserves an outbound
    /// channel permit BEFORE advancing the Noise AEAD send nonce, encrypts,
    /// and enqueues one Stream 0x03 frame (#746).
    async fn send_encrypted_frame(
        scrubber: Option<&WireScrubber>,
        session: &NoiseSession,
        tx: &mpsc::Sender<MeshFrame>,
        frame_type: MeshFrameType,
        plaintext: &[u8],
    ) -> Result<bool, io::Error> {
        let scrubbed = match scrubber {
            Some(s) => s.scrub_bytes(plaintext),
            None => std::borrow::Cow::Borrowed(plaintext),
        };

        // Hold the session's shared send_lock across reserve+encrypt+enqueue (#521, #746).
        // Reserving the channel permit before encrypt() guarantees a full or closed
        // channel never advances the Noise send nonce without enqueuing the frame.
        let _send_guard = session.send_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(permit) = tx.try_reserve() else {
            return Ok(false);
        };
        let ciphertext = session
            .encrypt(&scrubbed)
            .map_err(|e| io::Error::other(e.to_string()))?;
        permit.send(MeshFrame::new(EVENT_BUS_STREAM_ID, frame_type, ciphertext));
        Ok(true)
    }

    /// Forwards a local or ingested event to connected peer channels.
    pub async fn forward_local_event(&self, mut envelope: CatalogEventEnvelope) {
        // Drop events that exceeded maximum propagation hops
        if envelope.hop_count >= MAX_HOPS {
            return;
        }

        // Ensure origin_node is set
        if envelope.origin_node.is_none() {
            envelope.origin_node = Some(self.identity.node_urn.clone());
        }

        // Record in historical buffer for partition resync
        {
            let mut hist = self.history.write().await;
            if hist.len() >= self.history_capacity {
                hist.pop_front();
            }
            hist.push_back(envelope.clone());
        }

        let scrubber = self.wire_scrubber.read().await.clone();
        let peers_guard = self.peers.read().await;
        if peers_guard.is_empty() {
            return;
        }

        for peer in peers_guard.values() {
            // Anti-echo: do not forward event back to its originating node
            if envelope.origin_node.as_deref() == Some(&peer.node_urn) {
                continue;
            }

            // Tenant boundary check (#520): peer must be authorized for this project
            if !peer
                .session
                .remote_peer
                .allows_project(&envelope.source_project)
            {
                continue;
            }

            // Subscription check
            if !peer.filter.matches(&envelope) {
                continue;
            }

            let mut outbound = envelope.clone();
            outbound.hop_count += 1;

            if let Ok(json_bytes) = serde_json::to_vec(&outbound) {
                if let Ok(true) = Self::send_encrypted_frame(
                    scrubber.as_deref(),
                    &peer.session,
                    &peer.tx,
                    MeshFrameType::EventBroadcast,
                    &json_bytes,
                )
                .await
                {
                    self.forwarded_count.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    /// Processes an inbound wire frame received from a peer on Stream 0x03.
    pub async fn handle_inbound_frame(
        &self,
        peer_node_id: &str,
        session: &NoiseSession,
        frame: MeshFrame,
    ) -> Result<(), io::Error> {
        match frame.frame_type {
            MeshFrameType::SubscriptionFilter => {
                let plaintext = session
                    .decrypt(&frame.payload)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                let filter: MeshSubscriptionFilter = serde_json::from_slice(&plaintext)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

                let mut peers_guard = self.peers.write().await;
                if let Some(peer) = peers_guard.get_mut(peer_node_id) {
                    peer.filter = filter;
                }
                Ok(())
            }
            MeshFrameType::EventBroadcast => {
                let plaintext = session
                    .decrypt(&frame.payload)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                let envelope: CatalogEventEnvelope = serde_json::from_slice(&plaintext)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

                // 1. Anti-Echo: Drop if origin is self
                if envelope.origin_node.as_deref() == Some(&self.identity.node_urn) {
                    return Ok(());
                }

                // 1b. Tenant boundary check (#644, mirrors the #520 outbound
                // leg): a peer not authorized for the event's project must
                // not inject into that project's local event stream. Checked
                // before the dedup slot is consumed, so refused events leave
                // no state behind (fail-closed).
                if !session.remote_peer.allows_project(&envelope.source_project) {
                    crate::log_lifecycle!(
                        warn,
                        "[mesh-bridge] dropped EventBroadcast for project '{}' from unauthorized peer {peer_node_id}",
                        envelope.source_project
                    );
                    return Ok(());
                }

                // 2. Hop ceiling check
                if envelope.hop_count >= MAX_HOPS {
                    return Ok(());
                }

                // 3. Deduplication check
                let origin_key = envelope.origin_node.as_deref().unwrap_or(peer_node_id);
                let is_fresh = self
                    .dedup
                    .lock()
                    .await
                    .check_and_record(origin_key, envelope.seq);
                if !is_fresh {
                    return Ok(());
                }

                // 4. Update sequence high-water marks
                {
                    let peers_guard = self.peers.read().await;
                    if let Some(peer) = peers_guard.get(peer_node_id) {
                        peer.last_seen_seq.store(envelope.seq, Ordering::Relaxed);
                    }
                }
                let _ = self
                    .peer_registry
                    .write()
                    .await
                    .update_peer_seq(peer_node_id, envelope.seq);

                self.received_count.fetch_add(1, Ordering::Relaxed);

                // 5. Ingest into local bus (zero-disk-mutation guarantee)
                self.fleet_bus.publish_foreign(envelope);
                Ok(())
            }
            MeshFrameType::EventSyncRequest => {
                let plaintext = session
                    .decrypt(&frame.payload)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                let request: EventSyncRequest = serde_json::from_slice(&plaintext)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

                let hist = self.history.read().await;
                let response = EventCatchupSync::generate_sync_response_for_peer(
                    &self.identity.node_urn,
                    &request,
                    hist.iter(),
                    Some(&session.remote_peer),
                );

                let resp_bytes = serde_json::to_vec(&response)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

                let scrubber = self.wire_scrubber.read().await.clone();
                let peers_guard = self.peers.read().await;
                if let Some(peer) = peers_guard.get(peer_node_id) {
                    Self::send_encrypted_frame(
                        scrubber.as_deref(),
                        &peer.session,
                        &peer.tx,
                        MeshFrameType::EventSyncResponse,
                        &resp_bytes,
                    )
                    .await?;
                }
                Ok(())
            }
            MeshFrameType::EventSyncResponse => {
                let plaintext = session
                    .decrypt(&frame.payload)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                let response: EventSyncResponse = serde_json::from_slice(&plaintext)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

                // Tenant boundary check (#644): an unauthorized peer's
                // catch-up cannot smuggle events into another project's
                // stream — unauthorized events are dropped before ingest.
                let allowed = &session.remote_peer;
                let mut response = response;
                response
                    .events
                    .retain(|env| {
                        let ok = allowed.allows_project(&env.source_project);
                        if !ok {
                            crate::log_lifecycle!(
                                warn,
                                "[mesh-bridge] dropped catch-up event for project '{}' from unauthorized peer {peer_node_id}",
                                env.source_project
                            );
                        }
                        ok
                    });
                let mut dedup_guard = self.dedup.lock().await;
                let ingested = EventCatchupSync::ingest_sync_response(
                    &response,
                    &mut dedup_guard,
                    &self.fleet_bus,
                );
                if ingested > 0 {
                    self.received_count
                        .fetch_add(ingested as u64, Ordering::Relaxed);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Registers an established peer connection handle owned by the stream
    /// router and transmits the local subscription filter plus catch-up sync
    /// request. Frame ingress/egress is multiplexed by the router; the bridge
    /// only keeps the outbound channel for event forwarding.
    pub async fn register_peer_channel(
        self: &Arc<Self>,
        peer_node_id: String,
        session: Arc<NoiseSession>,
        tx: mpsc::Sender<MeshFrame>,
        local_filter: MeshSubscriptionFilter,
    ) {
        let handle = ActivePeerBridge {
            node_id: peer_node_id.clone(),
            node_urn: session.remote_peer.node_urn.clone(),
            alias: session.remote_peer.alias.clone(),
            session: session.clone(),
            filter: MeshSubscriptionFilter::all(),
            last_seen_seq: AtomicU64::new(session.remote_peer.last_seen_seq),
            tx: tx.clone(),
        };
        self.peers
            .write()
            .await
            .insert(peer_node_id.clone(), handle);

        let scrubber = self.wire_scrubber.read().await.clone();

        // Transmit local subscription filter frame to peer
        if let Ok(filter_bytes) = serde_json::to_vec(&local_filter) {
            let _ = Self::send_encrypted_frame(
                scrubber.as_deref(),
                &session,
                &tx,
                MeshFrameType::SubscriptionFilter,
                &filter_bytes,
            )
            .await;
        }

        // Request catch-up against the peer's known prior high-water mark
        let sync_req = EventCatchupSync::build_sync_request(
            &self.identity.node_urn,
            session.remote_peer.last_seen_seq,
            local_filter,
        );
        if let Ok(req_bytes) = serde_json::to_vec(&sync_req) {
            let _ = Self::send_encrypted_frame(
                scrubber.as_deref(),
                &session,
                &tx,
                MeshFrameType::EventSyncRequest,
                &req_bytes,
            )
            .await;
        }
    }

    /// Removes a disconnected peer's outbound channel.
    pub async fn unregister_peer(&self, peer_node_id: &str) {
        self.peers.write().await.remove(peer_node_id);
    }

    /// Returns live operational metrics: (active_peers, forwarded_events, received_events).
    pub async fn stats(&self) -> (usize, usize, usize) {
        let active = self.peers.read().await.len();
        let fwd = self.forwarded_count.load(Ordering::Relaxed) as usize;
        let recv = self.received_count.load(Ordering::Relaxed) as usize;
        (active, fwd, recv)
    }

    /// Persist event-sequence high-water marks that are still only in memory
    /// because the 50-event debounce has not fired yet. Called from the
    /// daemon's graceful shutdown so pending seqs are not lost on exit.
    pub async fn flush_peer_seqs(&self) {
        if let Err(error) = self.peer_registry.write().await.flush_peer_seqs() {
            crate::log_lifecycle!(
                warn,
                "[mesh-bridge] WARNING: failed to flush peer seqs: {error}"
            );
        }
    }

    /// Shuts down the bridge.
    pub fn shutdown(&self) {
        self.shutdown_notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::store::CatalogEvent;
    use tempfile::TempDir;

    #[test]
    fn test_subscription_filter_matching() {
        let envelope = CatalogEventEnvelope {
            seq: 1,
            timestamp: 100,
            source_project: "billing-service".to_string(),
            urn: Some("urn:kervan:artifact:billing-service:invoice.proto".to_string()),
            event: CatalogEvent::EntryInvalidated {
                urn: "urn:kervan:artifact:billing-service:invoice.proto".to_string(),
                reason: "Version bump".to_string(),
            },
            origin_node: Some("urn:kervan:node:origin-01".to_string()),
            hop_count: 0,
            correlation_id: None,
        };

        // All filter matches anything
        assert!(MeshSubscriptionFilter::all().matches(&envelope));

        // Exact project match
        let p_filter = MeshSubscriptionFilter {
            projects: vec!["billing-service".to_string()],
            ..Default::default()
        };
        assert!(p_filter.matches(&envelope));

        // Wrong project
        let p_wrong = MeshSubscriptionFilter {
            projects: vec!["auth-service".to_string()],
            ..Default::default()
        };
        assert!(!p_wrong.matches(&envelope));

        // URN prefix match
        let u_filter = MeshSubscriptionFilter {
            urn_prefixes: vec!["urn:kervan:artifact:billing-service:".to_string()],
            ..Default::default()
        };
        assert!(u_filter.matches(&envelope));

        // Category match
        let c_filter = MeshSubscriptionFilter {
            categories: vec!["artifact".to_string()],
            ..Default::default()
        };
        assert!(c_filter.matches(&envelope));
    }

    #[tokio::test]
    async fn test_mesh_event_bridge_anti_echo_and_dedup() {
        let dir = TempDir::new().unwrap();
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap(),
        ));

        let id_a = NodeIdentity::generate(Some("bridge-node-a".to_string()));
        let bus = Arc::new(FleetEventBus::new(32));
        let bridge = MeshEventBridge::start(id_a.clone(), bus.clone(), reg);

        let mut rx = bus.subscribe();

        // 1. Echo packet from self should be dropped
        let echo_envelope = CatalogEventEnvelope {
            seq: 1,
            timestamp: 100,
            source_project: "proj".to_string(),
            urn: None,
            event: CatalogEvent::EntryRemoved {
                urn: "urn:kervan:artifact:proj:old".to_string(),
            },
            origin_node: Some(id_a.node_urn.clone()),
            hop_count: 1,
            correlation_id: None,
        };

        let dummy_id = NodeIdentity::generate(None);
        let (session_a, dummy_session) =
            crate::mesh::establish_in_memory_session_pair(&id_a, &dummy_id);

        let echo_frame = MeshFrame::new(
            EVENT_BUS_STREAM_ID,
            MeshFrameType::EventBroadcast,
            dummy_session
                .encrypt(&serde_json::to_vec(&echo_envelope).unwrap())
                .unwrap(),
        );

        bridge
            .handle_inbound_frame(&dummy_id.node_id, &session_a, echo_frame)
            .await
            .unwrap();

        assert!(rx.try_recv().is_err(), "Self echo must not reach the bus");

        // 2. Normal foreign packet reaches the bus
        let foreign_envelope = CatalogEventEnvelope {
            seq: 2,
            timestamp: 100,
            source_project: "remote-p".to_string(),
            urn: None,
            event: CatalogEvent::EntryRemoved {
                urn: "urn:kervan:artifact:remote-p:del".to_string(),
            },
            origin_node: Some(dummy_id.node_urn.clone()),
            hop_count: 1,
            correlation_id: None,
        };

        let valid_frame = MeshFrame::new(
            EVENT_BUS_STREAM_ID,
            MeshFrameType::EventBroadcast,
            dummy_session
                .encrypt(&serde_json::to_vec(&foreign_envelope).unwrap())
                .unwrap(),
        );

        bridge
            .handle_inbound_frame(&dummy_id.node_id, &session_a, valid_frame.clone())
            .await
            .unwrap();

        let received = rx.try_recv().expect("Foreign event reaches bus");
        assert_eq!(received.seq, 2);

        // 3. Duplicate packet with same (origin_node, seq) is dropped by dedup ring buffer
        let dup_frame = MeshFrame::new(
            EVENT_BUS_STREAM_ID,
            MeshFrameType::EventBroadcast,
            dummy_session
                .encrypt(&serde_json::to_vec(&foreign_envelope).unwrap())
                .unwrap(),
        );
        bridge
            .handle_inbound_frame(&dummy_id.node_id, &session_a, dup_frame)
            .await
            .unwrap();

        assert!(rx.try_recv().is_err(), "Duplicate event must be dropped");

        bridge.shutdown();
    }

    #[tokio::test]
    async fn bridge_scrubs_outbound_event_broadcast_and_sync_response() {
        let dir = TempDir::new().unwrap();
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap(),
        ));

        let id_a = NodeIdentity::generate(Some("bridge-a".to_string()));
        let id_b = NodeIdentity::generate(Some("bridge-b".to_string()));
        let bus = Arc::new(FleetEventBus::new(32));
        let bridge = MeshEventBridge::start(id_a.clone(), bus, reg);

        let secret = "sk-super-secret-token-746";
        bridge
            .set_wire_scrubber(Arc::new(WireScrubber::new(&[secret.to_string()])))
            .await;

        let (session_a, session_b) = crate::mesh::establish_in_memory_session_pair(&id_a, &id_b);
        let session_a = Arc::new(session_a);
        let (tx, mut rx) = mpsc::channel::<MeshFrame>(16);

        bridge
            .register_peer_channel(
                id_b.node_id.clone(),
                session_a.clone(),
                tx,
                MeshSubscriptionFilter::all(),
            )
            .await;
        // Drain initial SubscriptionFilter + EventSyncRequest frames
        let f1 = rx.recv().await.unwrap();
        let _ = session_b.decrypt(&f1.payload).unwrap();
        let f2 = rx.recv().await.unwrap();
        let _ = session_b.decrypt(&f2.payload).unwrap();

        // 1. Outbound EventBroadcast must be scrubbed before encryption
        let secret_env = CatalogEventEnvelope {
            seq: 10,
            timestamp: 100,
            source_project: "proj-a".to_string(),
            urn: Some("urn:kervan:artifact:proj-a:doc".to_string()),
            event: CatalogEvent::EntryInvalidated {
                urn: "urn:kervan:artifact:proj-a:doc".to_string(),
                reason: format!("leaked {secret} here"),
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };
        bridge.forward_local_event(secret_env).await;

        let broadcast_frame = rx.recv().await.expect("outbound EventBroadcast");
        assert_eq!(broadcast_frame.frame_type, MeshFrameType::EventBroadcast);
        let plain = session_b.decrypt(&broadcast_frame.payload).unwrap();
        let text = String::from_utf8(plain).unwrap();
        assert!(!text.contains(secret), "secret must not cross wire: {text}");
        assert!(text.contains("[REDACTED_SECRET]"), "{text}");

        // 2. Outbound EventSyncResponse must also be scrubbed before encryption
        let sync_req =
            EventCatchupSync::build_sync_request(&id_b.node_urn, 0, MeshSubscriptionFilter::all());
        let req_frame = MeshFrame::new(
            EVENT_BUS_STREAM_ID,
            MeshFrameType::EventSyncRequest,
            session_b
                .encrypt(&serde_json::to_vec(&sync_req).unwrap())
                .unwrap(),
        );
        bridge
            .handle_inbound_frame(&id_b.node_id, &session_a, req_frame)
            .await
            .unwrap();

        let sync_resp_frame = rx.recv().await.expect("outbound EventSyncResponse");
        assert_eq!(sync_resp_frame.frame_type, MeshFrameType::EventSyncResponse);
        let resp_plain = session_b.decrypt(&sync_resp_frame.payload).unwrap();
        let resp_text = String::from_utf8(resp_plain).unwrap();
        assert!(
            !resp_text.contains(secret),
            "secret must not leak in sync response: {resp_text}"
        );
        assert!(resp_text.contains("[REDACTED_SECRET]"), "{resp_text}");

        bridge.shutdown();
    }

    #[tokio::test]
    async fn bridge_full_channel_does_not_desync_noise_send_nonce() {
        let dir = TempDir::new().unwrap();
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap(),
        ));

        let id_a = NodeIdentity::generate(Some("bridge-a".to_string()));
        let id_b = NodeIdentity::generate(Some("bridge-b".to_string()));
        let bus = Arc::new(FleetEventBus::new(32));
        let bridge = MeshEventBridge::start(id_a.clone(), bus, reg);

        let (session_a, session_b) = crate::mesh::establish_in_memory_session_pair(&id_a, &id_b);
        let session_a = Arc::new(session_a);
        let (tx, mut rx) = mpsc::channel::<MeshFrame>(2);

        bridge
            .register_peer_channel(
                id_b.node_id.clone(),
                session_a.clone(),
                tx.clone(),
                MeshSubscriptionFilter::all(),
            )
            .await;
        // Drain the 2 startup frames (SubscriptionFilter + EventSyncRequest)
        let f1 = rx.recv().await.unwrap();
        let _ = session_b.decrypt(&f1.payload).unwrap();
        let f2 = rx.recv().await.unwrap();
        let _ = session_b.decrypt(&f2.payload).unwrap();

        // Fill the capacity-2 channel with 2 unencrypted ping frames
        tx.try_send(MeshFrame::pong(0)).unwrap();
        tx.try_send(MeshFrame::pong(0)).unwrap();

        // Forward while full: must fail try_reserve() BEFORE session.encrypt()
        let dropped_env = CatalogEventEnvelope {
            seq: 1,
            timestamp: 100,
            source_project: "proj-a".to_string(),
            urn: None,
            event: CatalogEvent::EntryRemoved {
                urn: "urn:kervan:artifact:proj-a:dropped".to_string(),
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };
        bridge.forward_local_event(dropped_env).await;

        // Drain the 2 pings
        assert_eq!(rx.recv().await.unwrap().frame_type, MeshFrameType::Pong);
        assert_eq!(rx.recv().await.unwrap().frame_type, MeshFrameType::Pong);

        // Next forward must succeed AND decrypt cleanly with session_b
        let delivered_env = CatalogEventEnvelope {
            seq: 2,
            timestamp: 101,
            source_project: "proj-a".to_string(),
            urn: None,
            event: CatalogEvent::EntryRemoved {
                urn: "urn:kervan:artifact:proj-a:delivered".to_string(),
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };
        bridge.forward_local_event(delivered_env).await;

        let frame = rx.recv().await.expect("delivered EventBroadcast");
        let plain = session_b
            .decrypt(&frame.payload)
            .expect("Noise send nonce must remain synchronized after full-channel drop");
        let env: CatalogEventEnvelope = serde_json::from_slice(&plain).unwrap();
        assert_eq!(env.seq, 2);

        bridge.shutdown();
    }
}
