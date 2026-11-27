// TCP Transport Server, Client & Connection Management (Plan 23A)
//
// Invariant: Multiplexed async TCP transport over Tokio. Handles Noise XX handshakes,
// First-Encounter Consent Gate quarantine, wire scrubbing, and bidirectional frame streaming.

use super::framing::{MeshFrame, MeshFrameCodec, MeshFrameType};
use super::identity::NodeIdentity;
use super::noise::{
    build_initiator, build_responder, compute_sas_code, evaluate_remote_hello, HandshakeHello,
    HandshakeOutcome, NoiseSession,
};
use super::peers::{MeshPeer, PeerRegistry, TrustTier};
use super::wire_scrubber::WireScrubber;
use crate::config::MeshConfig;
use crate::utils::time::now_secs;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, RwLock};
use tokio_util::codec::Framed;
use tracing::{debug, info, trace, warn};

/// Maximum duration allowed for an individual frame-level handshake exchange step (10s).
pub const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum cumulative duration allowed for the entire mutual handshake (30s).
pub const HANDSHAKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum lifetime of a pending consent entry (issue #413): an unapproved
/// candidate held at the Consent Gate expires after 10 minutes and must
/// re-handshake. Pruned synchronously on every insert.
pub const PENDING_CONSENT_TTL_SECS: u64 = 600;

/// Candidate peer awaiting operator Consent Gate approval.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingConsentItem {
    pub candidate_peer: MeshPeer,
    pub sas_code: String,
    pub remote_addr: String,
    pub created_at: u64,
}

/// Pending consent entries carry no Noise session: the responder drops the
/// framed stream once the handshake ends, so an approved candidate always
/// re-establishes its channel through the normal pinned reconnect path
/// (issue #446) — no session is ever inserted without a stream attached.
pub type PendingConsentMap = HashMap<String, PendingConsentItem>;

pub struct MeshServerState {
    pub identity: NodeIdentity,
    pub registry: Arc<RwLock<PeerRegistry>>,
    pub scrubber: Arc<WireScrubber>,
    pub pending_consent: Arc<RwLock<PendingConsentMap>>,
    /// Capacity bound for `pending_consent` (honours `mesh.max_peers`).
    pub pending_consent_max: usize,
    /// Lifetime of a pending consent entry (`PENDING_CONSENT_TTL_SECS`).
    pub pending_consent_ttl_secs: u64,
    pub active_sessions: Arc<RwLock<HashMap<String, Arc<NoiseSession>>>>,
    pub event_bridge: Arc<RwLock<Option<Arc<super::bridge::MeshEventBridge>>>>,
    /// Multi-stream inbound router (Streams 0x03/0x05/0x07). When set it owns
    /// every established peer connection; the event-bridge-only fallback
    /// below applies only when no router was configured.
    pub stream_router: Arc<RwLock<Option<Arc<super::router::MeshStreamRouter>>>>,
    /// Bounds concurrent inbound connection handlers (issue #446): each
    /// accepted connection holds a permit for its handler's lifetime, so a
    /// single host cannot exhaust descriptors at handshake rate. Sized from
    /// `mesh.max_concurrent_connections` (global config only).
    pub connection_permits: Arc<tokio::sync::Semaphore>,
}

/// Helper trait converting owned `PeerRegistry` or shared `Arc<RwLock<PeerRegistry>>`.
pub trait IntoSharedRegistry {
    fn into_shared_registry(self) -> Arc<RwLock<PeerRegistry>>;
}

impl IntoSharedRegistry for Arc<RwLock<PeerRegistry>> {
    fn into_shared_registry(self) -> Arc<RwLock<PeerRegistry>> {
        self
    }
}

impl IntoSharedRegistry for PeerRegistry {
    fn into_shared_registry(self) -> Arc<RwLock<PeerRegistry>> {
        Arc::new(RwLock::new(self))
    }
}

/// Daemon background TCP server accepting authenticated mesh connections.
pub struct MeshTransportServer {
    pub local_addr: SocketAddr,
    pub state: Arc<MeshServerState>,
    shutdown_notify: Arc<Notify>,
}

impl MeshTransportServer {
    /// Starts the mesh transport server on the configured bind address and port.
    pub async fn start<R: IntoSharedRegistry>(
        identity: NodeIdentity,
        registry: R,
        config: &MeshConfig,
        scrubber: Arc<WireScrubber>,
    ) -> Result<Self, io::Error> {
        let bind_str = format!("{}:{}", config.bind_addr, config.listen_port);
        let listener = TcpListener::bind(&bind_str).await?;
        let local_addr = listener.local_addr()?;

        let state = Arc::new(MeshServerState {
            identity,
            registry: registry.into_shared_registry(),
            scrubber,
            pending_consent: Arc::new(RwLock::new(HashMap::new())),
            pending_consent_max: config.max_peers.max(1),
            pending_consent_ttl_secs: PENDING_CONSENT_TTL_SECS,
            active_sessions: Arc::new(RwLock::new(HashMap::new())),
            event_bridge: Arc::new(RwLock::new(None)),
            stream_router: Arc::new(RwLock::new(None)),
            connection_permits: Arc::new(tokio::sync::Semaphore::new(
                config.max_concurrent_connections.max(1),
            )),
        });

        let shutdown_notify = Arc::new(Notify::new());
        let s_notify = shutdown_notify.clone();
        let s_state = state.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = s_notify.notified() => break,
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, remote_addr)) => {
                                // Issue #446: reject beyond the configured
                                // handler cap instead of consuming another
                                // descriptor per spawn.
                                let permit = match try_acquire_connection_permit(
                                    &s_state.connection_permits,
                                ) {
                                    Ok(permit) => permit,
                                    Err(e) => {
                                        warn!(
                                            "[mesh] Connection from {remote_addr} refused: {e}"
                                        );
                                        continue;
                                    }
                                };
                                let c_state = s_state.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    if let Err(e) = handle_incoming_connection(stream, remote_addr, c_state).await {
                                        warn!("[mesh] Connection error from {remote_addr}: {e}");
                                    }
                                });
                            }
                            Err(e) => {
                                warn!("[mesh] Accept error: {e}");
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            state,
            shutdown_notify,
        })
    }

    /// Operator Consent Gate approval: pins the peer. The channel itself is
    /// NOT pre-seeded: the suspended handshake's stream is long gone, so the
    /// approved peer re-establishes through the normal pinned reconnect path
    /// (issue #446). `active_sessions` never reports a stream-less session.
    pub async fn approve_consent(
        &self,
        node_id: &str,
        trust_tier: TrustTier,
    ) -> Result<MeshPeer, io::Error> {
        let item_opt = self.state.pending_consent.write().await.remove(node_id);
        let item = item_opt.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No pending consent found for node")
        })?;

        // Issue #569: expiry is enforced at approval too, not only on a later
        // insert. The entry was already removed above, so a stale candidate is
        // both dropped and refused; it must re-handshake to re-enter the gate.
        let age = now_secs().saturating_sub(item.created_at);
        if age >= self.state.pending_consent_ttl_secs {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "Pending consent for '{node_id}' expired (age {age}s >= TTL {}s); re-handshake required",
                    self.state.pending_consent_ttl_secs
                ),
            ));
        }

        let mut peer = item.candidate_peer;
        peer.trust_tier = trust_tier;

        {
            crate::mesh::refresh_registry(&self.state.registry).await;
            let mut reg = self.state.registry.write().await;
            reg.pin_peer(peer.clone())?;
        }

        Ok(peer)
    }

    /// Operator Consent Gate rejection: drops the pending candidate.
    pub async fn reject_consent(&self, node_id: &str) -> bool {
        self.state
            .pending_consent
            .write()
            .await
            .remove(node_id)
            .is_some()
    }

    /// Lists all candidates currently suspended at the Consent Gate.
    pub async fn list_pending(&self) -> Vec<PendingConsentItem> {
        self.state
            .pending_consent
            .read()
            .await
            .values()
            .cloned()
            .collect()
    }

    /// Resolves a pending consent candidate from an exact node id, exact URN,
    /// exact SAS code, or a case-insensitive alias / >=8-hex node-id prefix
    /// that matches EXACTLY ONE pending entry (issue #412). Ambiguous prefix
    /// or alias matches are refused with an error naming the candidates —
    /// never resolved by map iteration order.
    pub async fn find_pending_node_id(&self, identifier: &str) -> Result<Option<String>, String> {
        let pending = self.state.pending_consent.read().await;
        resolve_pending_identifier(&pending, identifier)
    }

    /// Operator Consent Gate approval by SAS PIN, URN, alias, or node ID.
    pub async fn approve_consent_flexible(
        &self,
        identifier: &str,
        trust_tier: TrustTier,
    ) -> Result<MeshPeer, io::Error> {
        let node_id = match self.find_pending_node_id(identifier).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("No pending consent found matching '{identifier}'"),
                ))
            }
            Err(msg) => return Err(io::Error::new(io::ErrorKind::InvalidInput, msg)),
        };
        self.approve_consent(&node_id, trust_tier).await
    }

    /// Operator Consent Gate rejection by SAS PIN, URN, alias, or node ID.
    /// Returns `Err` on an ambiguous identifier: refusal must be explicit,
    /// never decided by iteration order.
    pub async fn reject_consent_flexible(&self, identifier: &str) -> Result<bool, io::Error> {
        match self.find_pending_node_id(identifier).await {
            Ok(Some(node_id)) => Ok(self.reject_consent(&node_id).await),
            Ok(None) => Ok(false),
            Err(msg) => Err(io::Error::new(io::ErrorKind::InvalidInput, msg)),
        }
    }

    /// Blocks a peer by query, sets tier to Untrusted, and severs any active session.
    /// The peer's Noise static key is captured from the live session before it
    /// is dropped so the denylist binds both key flavors (issue #445).
    pub async fn block_peer(&self, query: &str) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        // Resolve the target first so its live session can donate its
        // remote Noise static key to the denylist record.
        let node_id = {
            let reg = self.state.registry.read().await;
            reg.find_peer_id(query)
        };
        let noise_static_hex = match &node_id {
            Some(id) => {
                let sessions = self.state.active_sessions.read().await;
                sessions
                    .get(id)
                    .map(|s| s.remote_noise_static_hex().to_string())
            }
            None => None,
        };
        let blocked = {
            let mut reg = self.state.registry.write().await;
            reg.block_peer(query, noise_static_hex.as_deref())?
        };
        if let Some(ref peer) = blocked {
            // Immediately drop active session and sever live router/bridge state (#746)
            self.state
                .active_sessions
                .write()
                .await
                .remove(&peer.node_id);
            if let Some(router) = self.state.stream_router.read().await.clone() {
                router.disconnect_peer(&peer.node_id).await;
            }
            if let Some(bridge) = self.state.event_bridge.read().await.clone() {
                bridge.unregister_peer(&peer.node_id).await;
            }
        }
        Ok(blocked)
    }

    /// Restores a peer's trust tier from Untrusted back to specified tier.
    pub async fn unblock_peer(
        &self,
        query: &str,
        tier: TrustTier,
    ) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        let mut reg = self.state.registry.write().await;
        reg.unblock_peer(query, tier)
    }

    /// Removes a peer from the registry and drops its active session.
    pub async fn remove_peer(&self, query: &str) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        let outcome = {
            let mut reg = self.state.registry.write().await;
            if let Some(peer_id) = reg.find_peer_id(query) {
                let removed = reg.get_peer(&peer_id).cloned();
                reg.unpin_peer(&peer_id)?;
                Some((peer_id, removed))
            } else {
                None
            }
        };
        if let Some((peer_id, removed)) = outcome {
            self.state.active_sessions.write().await.remove(&peer_id);
            if let Some(router) = self.state.stream_router.read().await.clone() {
                router.disconnect_peer(&peer_id).await;
            }
            if let Some(bridge) = self.state.event_bridge.read().await.clone() {
                bridge.unregister_peer(&peer_id).await;
            }
            Ok(removed)
        } else {
            Ok(None)
        }
    }

    /// Updates an existing peer's trust tier.
    pub async fn set_peer_tier(
        &self,
        query: &str,
        tier: TrustTier,
    ) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        let mut reg = self.state.registry.write().await;
        reg.set_tier(query, tier)
    }

    /// Returns list of node IDs with active established sessions.
    pub async fn list_active_peers(&self) -> Vec<String> {
        self.state
            .active_sessions
            .read()
            .await
            .keys()
            .cloned()
            .collect()
    }

    /// Binds an active Fleet Event Bus Bridge to this transport server.
    pub async fn set_event_bridge(&self, bridge: Arc<super::bridge::MeshEventBridge>) {
        *self.state.event_bridge.write().await = Some(bridge);
    }

    /// Accesses the attached Fleet Event Bus Bridge, if any.
    pub async fn event_bridge(&self) -> Option<Arc<super::bridge::MeshEventBridge>> {
        self.state.event_bridge.read().await.clone()
    }

    /// Binds the multi-stream inbound router that owns established peer
    /// connections (Streams 0x03 event bus, 0x05 meta-tool RPC, 0x07 aborts).
    pub async fn set_stream_router(&self, router: Arc<super::router::MeshStreamRouter>) {
        *self.state.stream_router.write().await = Some(router);
    }

    /// Shuts down the listener.
    pub fn shutdown(&self) {
        self.shutdown_notify.notify_waiters();
    }
}

/// Mesh outbound client connecting to a remote node endpoint.
pub struct MeshClient;

impl MeshClient {
    /// Connects to a remote peer endpoint and completes the Noise XX handshake,
    /// returning the established TcpStream alongside the handshake outcome.
    #[tracing::instrument(skip_all, fields(endpoint = %endpoint))]
    pub async fn connect_stream(
        endpoint: &str,
        identity: &NodeIdentity,
        registry: Arc<RwLock<PeerRegistry>>,
    ) -> Result<(HandshakeOutcome, Option<TcpStream>), io::Error> {
        tokio::time::timeout(
            HANDSHAKE_TOTAL_TIMEOUT,
            Self::connect_stream_inner(endpoint, identity, registry),
        )
        .await
        .map_err(|_| {
            warn!(
                "[mesh] Handshake initiator overall timeout ({:?}) exceeded dialing '{endpoint}'",
                HANDSHAKE_TOTAL_TIMEOUT
            );
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "Handshake with '{endpoint}' timed out after {:?}",
                    HANDSHAKE_TOTAL_TIMEOUT
                ),
            )
        })?
    }

    async fn connect_stream_inner(
        endpoint: &str,
        identity: &NodeIdentity,
        registry: Arc<RwLock<PeerRegistry>>,
    ) -> Result<(HandshakeOutcome, Option<TcpStream>), io::Error> {
        debug!("[mesh] Handshake initiator connecting to '{endpoint}'");
        let stream = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, TcpStream::connect(endpoint))
            .await
            .map_err(|_| {
                warn!("[mesh] Initiator TCP connect timed out dialing '{endpoint}'");
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Connect timeout to '{endpoint}'"),
                )
            })??;
        let mut framed = Framed::new(stream, MeshFrameCodec::pre_auth());

        let mut initiator =
            build_initiator(identity).map_err(|e| io::Error::other(e.to_string()))?;

        // 1. Send Handshake Message 1 (-> e)
        let mut msg1_buf = [0u8; 1024];
        let len1 = initiator
            .write_message(&[], &mut msg1_buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        framed
            .send(MeshFrame::new(
                0,
                MeshFrameType::Handshake,
                msg1_buf[..len1].to_vec(),
            ))
            .await?;
        trace!("[mesh] Initiator sent handshake msg1 ({len1} B) to '{endpoint}'");

        // 2. Receive Handshake Message 2 (<- e, ee, s, es + Hello)
        let frame2 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
            .await
            .map_err(|_| {
                warn!("[mesh] Initiator step timeout awaiting msg2 from '{endpoint}'");
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Timeout awaiting msg2 from '{endpoint}'"),
                )
            })?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Connection closed"))??;
        if frame2.frame_type != MeshFrameType::Handshake {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected handshake frame",
            ));
        }
        trace!(
            "[mesh] Initiator received handshake msg2 ({} B) from '{endpoint}'",
            frame2.payload.len()
        );

        let mut payload_buf = [0u8; 4096];
        let len_hello = initiator
            .read_message(&frame2.payload, &mut payload_buf)
            .map_err(|e| io::Error::other(e.to_string()))?;

        let hello: HandshakeHello = serde_json::from_slice(&payload_buf[..len_hello])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

        let remote_static = initiator
            .get_remote_static()
            .ok_or_else(|| io::Error::other("Missing remote static key"))?
            .to_vec();
        hello
            .verify(&remote_static)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
        debug!(
            "[mesh] Initiator verified remote hello from '{}' ({})",
            hello.alias, hello.node_urn
        );

        // 3. Send Handshake Message 3 (-> s, se + Hello)
        let (_, local_pub) = identity.derive_noise_static_keypair();
        let my_hello = HandshakeHello::create(identity, &local_pub)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let hello_json =
            serde_json::to_vec(&my_hello).map_err(|e| io::Error::other(e.to_string()))?;

        let mut msg3_buf = [0u8; 4096];
        let len3 = initiator
            .write_message(&hello_json, &mut msg3_buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        framed
            .send(MeshFrame::new(
                0,
                MeshFrameType::Handshake,
                msg3_buf[..len3].to_vec(),
            ))
            .await?;
        trace!("[mesh] Initiator sent handshake msg3 ({len3} B) to '{endpoint}'");

        let sas_code = compute_sas_code(initiator.get_handshake_hash());
        let transport = initiator
            .into_transport_mode()
            .map_err(|e| io::Error::other(e.to_string()))?;

        let (peer, is_first_encounter) = {
            let reg = registry.read().await;
            evaluate_remote_hello(&hello, &reg, Some(endpoint), &remote_static)
                .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?
        };
        debug!(
            "[mesh] Initiator evaluated peer '{}': first_encounter={is_first_encounter}",
            peer.alias
        );

        let session = NoiseSession::new(transport, peer.clone());

        // 4. Await Server Handshake Confirmation / Consent Signal / Error
        let conf_frame = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
            .await
            .map_err(|_| {
                warn!("[mesh] Initiator step timeout awaiting confirmation from '{endpoint}'");
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Timeout awaiting confirmation from '{endpoint}'"),
                )
            })?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "Connection closed by remote peer",
                )
            })??;
        trace!(
            "[mesh] Initiator received confirmation frame (type={:?}, {} B) from '{endpoint}'",
            conf_frame.frame_type,
            conf_frame.payload.len()
        );

        if conf_frame.frame_type == MeshFrameType::Error {
            let err_text = String::from_utf8_lossy(&conf_frame.payload).to_string();
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, err_text));
        }

        let is_server_quarantined = if conf_frame.frame_type == MeshFrameType::ConsentSignal {
            let remote_sig = session
                .decrypt(&conf_frame.payload)
                .map_err(|e| io::Error::other(e.to_string()))?;
            remote_sig == b"PENDING_CONSENT"
        } else {
            false
        };

        if is_first_encounter || is_server_quarantined {
            warn!(
                "[mesh] Initiator session with '{}' quarantined (first_encounter={is_first_encounter}, server_quarantined={is_server_quarantined})",
                peer.alias
            );
            Ok((
                HandshakeOutcome::Quarantined {
                    session,
                    candidate_peer: peer,
                    sas_code,
                },
                None,
            ))
        } else {
            info!(
                "[mesh] Initiator established session with trusted peer '{}' ({})",
                peer.alias, peer.node_urn
            );
            let stream = framed.into_inner();
            Ok((HandshakeOutcome::Established(session), Some(stream)))
        }
    }

    /// Connects to a remote peer endpoint and completes the Noise XX handshake.
    pub async fn connect(
        endpoint: &str,
        identity: &NodeIdentity,
        registry: Arc<RwLock<PeerRegistry>>,
    ) -> Result<HandshakeOutcome, io::Error> {
        let (outcome, _) = Self::connect_stream(endpoint, identity, registry).await?;
        Ok(outcome)
    }
}

#[tracing::instrument(skip_all, fields(peer = %remote_addr))]
async fn handle_incoming_connection(
    stream: TcpStream,
    remote_addr: SocketAddr,
    state: Arc<MeshServerState>,
) -> Result<(), io::Error> {
    tokio::time::timeout(
        HANDSHAKE_TOTAL_TIMEOUT,
        handle_incoming_connection_inner(stream, remote_addr, state),
    )
    .await
    .map_err(|_| {
        warn!(
            "[mesh] Handshake responder overall timeout ({:?}) exceeded for incoming connection from {remote_addr}",
            HANDSHAKE_TOTAL_TIMEOUT
        );
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "Handshake with {remote_addr} timed out after {:?}",
                HANDSHAKE_TOTAL_TIMEOUT
            ),
        )
    })?
}

async fn handle_incoming_connection_inner(
    stream: TcpStream,
    remote_addr: SocketAddr,
    state: Arc<MeshServerState>,
) -> Result<(), io::Error> {
    debug!("[mesh] Handshake responder accepted incoming connection from {remote_addr}");
    let mut framed = Framed::new(stream, MeshFrameCodec::pre_auth());
    let mut responder =
        build_responder(&state.identity).map_err(|e| io::Error::other(e.to_string()))?;

    // 1. Receive Handshake Message 1 (-> e)
    let frame1 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
        .await
        .map_err(|_| {
            warn!("[mesh] Responder step timeout awaiting msg1 from {remote_addr}");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting msg1 from {remote_addr}"),
            )
        })?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on handshake"))??;
    // Frame-type invariant (issue #446): both handshake frames are validated
    // on the responder exactly like the initiator validates them — a
    // non-handshake frame never reaches the Noise handshake reader.
    if frame1.frame_type != MeshFrameType::Handshake {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected handshake frame (msg1)",
        ));
    }
    trace!(
        "[mesh] Responder received handshake msg1 ({} B) from {remote_addr}",
        frame1.payload.len()
    );

    let mut dummy_payload = [0u8; 1024];
    responder
        .read_message(&frame1.payload, &mut dummy_payload)
        .map_err(|e| io::Error::other(e.to_string()))?;

    // 2. Send Handshake Message 2 (<- e, ee, s, es + Hello)
    let (_, local_pub) = state.identity.derive_noise_static_keypair();
    let my_hello = HandshakeHello::create(&state.identity, &local_pub)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let hello_json = serde_json::to_vec(&my_hello).map_err(|e| io::Error::other(e.to_string()))?;

    let mut msg2_buf = [0u8; 4096];
    let len2 = responder
        .write_message(&hello_json, &mut msg2_buf)
        .map_err(|e| io::Error::other(e.to_string()))?;
    framed
        .send(MeshFrame::new(
            0,
            MeshFrameType::Handshake,
            msg2_buf[..len2].to_vec(),
        ))
        .await?;
    trace!("[mesh] Responder sent handshake msg2 ({len2} B) to {remote_addr}");

    // 3. Receive Handshake Message 3 (-> s, se + Hello)
    let frame3 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
        .await
        .map_err(|_| {
            warn!("[mesh] Responder step timeout awaiting msg3 from {remote_addr}");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting msg3 from {remote_addr}"),
            )
        })?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on msg 3"))??;
    if frame3.frame_type != MeshFrameType::Handshake {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected handshake frame (msg3)",
        ));
    }
    trace!(
        "[mesh] Responder received handshake msg3 ({} B) from {remote_addr}",
        frame3.payload.len()
    );

    let mut payload_buf = [0u8; 4096];
    let len3 = responder
        .read_message(&frame3.payload, &mut payload_buf)
        .map_err(|e| io::Error::other(e.to_string()))?;

    let remote_hello: HandshakeHello = serde_json::from_slice(&payload_buf[..len3])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let remote_static = responder
        .get_remote_static()
        .ok_or_else(|| io::Error::other("Missing remote static key"))?
        .to_vec();
    remote_hello
        .verify(&remote_static)
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    debug!(
        "[mesh] Responder verified remote hello from '{}' ({})",
        remote_hello.alias, remote_hello.node_urn
    );

    let sas_code = compute_sas_code(responder.get_handshake_hash());
    let transport = responder
        .into_transport_mode()
        .map_err(|e| io::Error::other(e.to_string()))?;

    debug!(
        "[mesh] Responder evaluating remote hello for '{}' ({})",
        remote_hello.alias, remote_hello.node_urn
    );
    let eval_result = {
        let reg = state.registry.read().await;
        evaluate_remote_hello(
            &remote_hello,
            &reg,
            Some(&remote_addr.to_string()),
            &remote_static,
        )
    };

    let (peer, is_first_encounter) = match eval_result {
        Ok(res) => res,
        Err(e) => {
            let err_text = e.to_string();
            let scrubbed_err = state.scrubber.scrub_text(&err_text);
            warn!(
                "[mesh] Responder rejected connection from '{}': {err_text}",
                remote_hello.alias
            );
            let _ = framed
                .send(MeshFrame::new(
                    0,
                    MeshFrameType::Error,
                    scrubbed_err.as_bytes().to_vec(),
                ))
                .await;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, err_text));
        }
    };
    debug!(
        "[mesh] Responder evaluated peer '{}': first_encounter={is_first_encounter}",
        peer.alias
    );

    let session = Arc::new(NoiseSession::new(transport, peer.clone()));

    if is_first_encounter {
        let item = PendingConsentItem {
            candidate_peer: peer.clone(),
            sas_code,
            remote_addr: remote_addr.to_string(),
            created_at: now_secs(),
        };
        // Insert-time maintenance (issue #413): expired candidates are pruned
        // and the capacity bound (mesh.max_peers) is enforced by evicting the
        // oldest candidates — the map can no longer grow at handshake rate.
        // Admit and insert share one write acquisition so concurrent
        // first-encounters cannot slip past the bound. The Noise session is
        // deliberately NOT retained (issue #446): its framed stream dies with
        // this handler, so approval re-establishes via the pinned reconnect
        // path instead of inserting a stream-less "active" session.
        {
            let mut pending = state.pending_consent.write().await;
            let evicted = admit_pending_consent(
                &mut pending,
                state.pending_consent_ttl_secs,
                state.pending_consent_max,
                item.created_at,
            );
            for evicted_node in &evicted {
                debug!(
                    "[mesh] Consent Gate candidate '{evicted_node}' evicted (expired or capacity bound)"
                );
            }
            pending.insert(peer.node_id.clone(), item);
        }

        // Notify client of quarantined Consent Gate status
        let ack = session
            .encrypt(b"PENDING_CONSENT")
            .map_err(|e| io::Error::other(e.to_string()))?;
        framed
            .send(MeshFrame::new(0, MeshFrameType::ConsentSignal, ack))
            .await?;

        info!(
            "[mesh] First encounter connection from '{}' placed in Consent Gate",
            peer.alias
        );
    } else {
        debug!(
            "[mesh] Responder inserting session for peer '{}' into active_sessions",
            peer.alias
        );
        state
            .active_sessions
            .write()
            .await
            .insert(peer.node_id.clone(), session.clone());

        // Notify client of established status
        let ack = session
            .encrypt(b"ESTABLISHED")
            .map_err(|e| io::Error::other(e.to_string()))?;
        framed
            .send(MeshFrame::new(0, MeshFrameType::ConsentSignal, ack))
            .await?;

        info!(
            "[mesh] Established zero-touch session with trusted peer '{}'",
            peer.alias
        );

        let stream = framed.into_inner();
        let router_opt = state.stream_router.read().await.clone();
        if let Some(router) = router_opt {
            let epoch = router
                .attach(
                    peer.node_id.clone(),
                    session.clone(),
                    stream,
                    super::bridge::MeshSubscriptionFilter::all(),
                )
                .await;
            debug!(
                "[mesh] Responder attached router stream for peer '{}' (epoch {epoch})",
                peer.alias
            );
        } else {
            debug!(
                "[mesh] No stream router configured; established connection from peer '{}' carries no frame service",
                peer.alias
            );
        }
    }

    Ok(())
}

/// Collects the pending node ids whose item satisfies `pred`.
fn matching_pending_ids(
    pending: &PendingConsentMap,
    pred: impl Fn(&str, &PendingConsentItem) -> bool,
) -> Vec<String> {
    pending
        .iter()
        .filter(|(id, item)| pred(id.as_str(), item))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Core of [`MeshTransportServer::find_pending_node_id`]: exact node id, exact
/// URN, exact SAS code, or a unique case-insensitive alias / >=8-hex prefix.
/// Ambiguous matches return `Err` naming every candidate instead of picking
/// one by map iteration order (issue #412).
fn resolve_pending_identifier(
    pending: &PendingConsentMap,
    identifier: &str,
) -> Result<Option<String>, String> {
    let q = identifier.trim();
    let stripped = q.strip_prefix("urn:kervan:node:").unwrap_or(q);

    // Exact node id and exact URN are unambiguous by construction.
    for (node_id, item) in pending.iter() {
        if node_id == stripped || item.candidate_peer.node_urn == q {
            return Ok(Some(node_id.clone()));
        }
    }

    // SAS code match (exact); a collision between two pending handshakes
    // is refused rather than approved by chance.
    let sas_hits = matching_pending_ids(pending, |_, item| item.sas_code == q);
    // Case-insensitive alias match (exact alias only, no prefixing).
    let alias_hits = matching_pending_ids(pending, |_, item| {
        item.candidate_peer.alias.eq_ignore_ascii_case(q)
    });
    // Hex node-id prefix match (minimum 8 chars).
    let prefix_hits = if stripped.len() >= 8 {
        matching_pending_ids(pending, |id, _| id.starts_with(stripped))
    } else {
        Vec::new()
    };

    for (label, hits) in [
        ("SAS code", sas_hits),
        ("alias", alias_hits),
        ("node-id prefix", prefix_hits),
    ] {
        match hits.len() {
            0 => continue,
            1 => return Ok(Some(hits.into_iter().next().expect("len checked"))),
            _ => {
                let mut listed = hits.clone();
                listed.sort();
                return Err(format!(
                    "'{identifier}' matches {} pending consent candidates by {label} ({}); use the full node id, URN, or SAS code to disambiguate",
                    listed.len(),
                    listed.join(", ")
                ));
            }
        }
    }
    Ok(None)
}

/// Insert-time maintenance for the pending-consent map (issue #413): prunes
/// entries older than `ttl_secs` and, while still at or above `max`, evicts
/// the oldest candidates (deterministic tie-break on node id). Returns the
/// evicted node ids in eviction order. Synchronous by design — no background
/// sweep task is needed because every insert pays for the prune.
fn admit_pending_consent(
    pending: &mut PendingConsentMap,
    ttl_secs: u64,
    max: usize,
    now: u64,
) -> Vec<String> {
    let mut evicted = Vec::new();
    let expired: Vec<String> = pending
        .iter()
        .filter(|(_, item)| now.saturating_sub(item.created_at) >= ttl_secs)
        .map(|(node_id, _)| node_id.clone())
        .collect();
    for node_id in expired {
        pending.remove(&node_id);
        evicted.push(node_id);
    }
    while pending.len() > max {
        let oldest = pending
            .iter()
            .min_by_key(|(_, item)| (item.created_at, item.candidate_peer.node_id.clone()))
            .map(|(node_id, _)| node_id.clone());
        match oldest {
            Some(node_id) => {
                pending.remove(&node_id);
                evicted.push(node_id);
            }
            None => break,
        }
    }
    evicted
}

/// Acquires one of the bounded connection-handler permits (issue #446).
/// Fails with `WouldBlock` semantics when the configured handler cap is
/// already saturated — the caller rejects the connection immediately instead
/// of holding another descriptor in a queue.
fn try_acquire_connection_permit(
    permits: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit, io::Error> {
    permits.clone().try_acquire_owned().map_err(|_| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "mesh concurrent connection handler limit reached",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hermetic Consent Gate state backed by a tempdir registry path.
    fn test_gate() -> (tempfile::TempDir, MeshTransportServer, Arc<MeshServerState>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry =
            PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("registry");
        let state = Arc::new(MeshServerState {
            identity: NodeIdentity::generate(Some("gate".to_string())),
            registry: Arc::new(RwLock::new(registry)),
            scrubber: Arc::new(WireScrubber::new(&[])),
            pending_consent: Arc::new(RwLock::new(PendingConsentMap::new())),
            pending_consent_max: 32,
            pending_consent_ttl_secs: PENDING_CONSENT_TTL_SECS,
            active_sessions: Arc::new(RwLock::new(HashMap::new())),
            event_bridge: Arc::new(RwLock::new(None)),
            stream_router: Arc::new(RwLock::new(None)),
            connection_permits: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let server = MeshTransportServer {
            local_addr: "127.0.0.1:0".parse().expect("addr"),
            state: state.clone(),
            shutdown_notify: Arc::new(Notify::new()),
        };
        (dir, server, state)
    }

    fn pending_item(node_id: &str, created_at: u64) -> (String, PendingConsentItem) {
        let candidate = MeshPeer {
            node_id: node_id.to_string(),
            node_urn: format!("urn:kervan:node:{node_id}"),
            alias: format!("alias-{node_id}"),
            public_key_base64: "test-key".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: created_at,
            last_seen_at: created_at,
            pinned_at: 0,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };
        (
            node_id.to_string(),
            PendingConsentItem {
                candidate_peer: candidate,
                sas_code: format!("00{node_id}-000"),
                remote_addr: "127.0.0.1:9".to_string(),
                created_at,
            },
        )
    }

    /// Issue #412: exact identifiers resolve; an alias or >=8-hex prefix that
    /// matches multiple pending candidates is refused with an error naming
    /// them — never resolved by HashMap iteration order.
    #[test]
    fn pending_identifier_resolution_refuses_ambiguity() {
        let mut map: PendingConsentMap = PendingConsentMap::new();
        let (ka, va) = pending_item("aaaaaaaa1111", 1);
        let (kb, vb) = pending_item("aaaaaaaa2222", 2);
        map.insert(ka, va);
        map.insert(kb, vb);
        // Distinct SAS codes for the two candidates.
        map.get_mut("aaaaaaaa1111").unwrap().sas_code = "111-111".to_string();
        map.get_mut("aaaaaaaa2222").unwrap().sas_code = "222-222".to_string();

        // Exact node id, exact URN, and exact SAS resolve.
        assert_eq!(
            resolve_pending_identifier(&map, "aaaaaaaa1111")
                .unwrap()
                .as_deref(),
            Some("aaaaaaaa1111")
        );
        assert_eq!(
            resolve_pending_identifier(&map, "urn:kervan:node:aaaaaaaa2222")
                .unwrap()
                .as_deref(),
            Some("aaaaaaaa2222")
        );
        assert_eq!(
            resolve_pending_identifier(&map, "222-222")
                .unwrap()
                .as_deref(),
            Some("aaaaaaaa2222")
        );

        // Shared alias across two candidates: refused, not order-resolved.
        map.get_mut("aaaaaaaa1111").unwrap().candidate_peer.alias = "shared".to_string();
        map.get_mut("aaaaaaaa2222").unwrap().candidate_peer.alias = "shared".to_string();
        let err = resolve_pending_identifier(&map, "shared").unwrap_err();
        assert!(err.contains("2 pending consent candidates"), "{err}");
        assert!(
            err.contains("aaaaaaaa1111") && err.contains("aaaaaaaa2222"),
            "{err}"
        );

        // Shared 8-hex prefix: refused the same way.
        let err = resolve_pending_identifier(&map, "aaaaaaaa").unwrap_err();
        assert!(err.contains("node-id prefix"), "{err}");

        // Unique alias still resolves.
        map.get_mut("aaaaaaaa2222").unwrap().candidate_peer.alias = "unique-b".to_string();
        assert_eq!(
            resolve_pending_identifier(&map, "UNIQUE-B")
                .unwrap()
                .as_deref(),
            Some("aaaaaaaa2222"),
            "alias matching is case-insensitive"
        );

        // Unique prefix still resolves.
        assert_eq!(
            resolve_pending_identifier(&map, "aaaaaaaa1")
                .unwrap()
                .as_deref(),
            Some("aaaaaaaa1111")
        );

        // No match anywhere: None, no error.
        assert!(resolve_pending_identifier(&map, "ffffffff")
            .unwrap()
            .is_none());
        // Short prefixes (< 8 hex) never match.
        assert!(resolve_pending_identifier(&map, "aaaaaa")
            .unwrap()
            .is_none());
    }

    /// Issue #413: expired candidates are pruned on insert, so the Consent
    /// Gate map cannot accumulate stale unapproved handshakes.
    #[test]
    fn pending_consent_prune_drops_expired_entries() {
        let now = 1_000_000u64;
        let mut map: PendingConsentMap = PendingConsentMap::new();
        let (k1, v1) = pending_item("node-old", now - PENDING_CONSENT_TTL_SECS - 1);
        let (k2, v2) = pending_item("node-fresh", now - 1);
        map.insert(k1, v1);
        map.insert(k2, v2);

        let evicted = admit_pending_consent(&mut map, PENDING_CONSENT_TTL_SECS, 32, now);

        assert_eq!(evicted, vec!["node-old".to_string()]);
        assert!(!map.contains_key("node-old"));
        assert!(map.contains_key("node-fresh"));
    }

    /// Issue #413: at capacity the oldest candidate is evicted (never the
    /// newest), honouring `mesh.max_peers` so an unauthenticated LAN host
    /// cannot grow the map at handshake rate until OOM.
    #[test]
    fn pending_consent_cap_evicts_oldest_first() {
        let now = 1_000_000u64;
        let mut map: PendingConsentMap = PendingConsentMap::new();
        for (i, age) in [50u64, 40, 30].iter().enumerate() {
            let (k, v) = pending_item(&format!("node-{i}"), now - age);
            map.insert(k, v);
        }

        let evicted = admit_pending_consent(&mut map, PENDING_CONSENT_TTL_SECS, 2, now);

        assert_eq!(evicted, vec!["node-0".to_string()]);
        assert!(!map.contains_key("node-0"));
        assert!(map.contains_key("node-1"));
        assert!(map.contains_key("node-2"));
    }

    /// Issue #413: a zero-capacity configuration still admits exactly one
    /// candidate (the bound never collapses to zero slots).
    #[test]
    fn pending_consent_cap_floor_is_one() {
        let now = 1_000_000u64;
        let mut map: PendingConsentMap = PendingConsentMap::new();
        let (k, v) = pending_item("node-a", now);
        map.insert(k, v);

        let evicted = admit_pending_consent(&mut map, PENDING_CONSENT_TTL_SECS, 0, now);

        assert_eq!(evicted, vec!["node-a".to_string()]);
        assert!(map.is_empty());
    }

    /// Issue #446: connection-handler permits are bounded — the last permit
    /// is acquirable, and beyond the cap acquisition fails immediately with a
    /// clear error instead of queueing another descriptor.
    #[test]
    fn connection_permit_cap_rejects_beyond_limit() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));

        let first = try_acquire_connection_permit(&permits).expect("first permit");
        assert_eq!(permits.available_permits(), 0);

        let err = try_acquire_connection_permit(&permits).expect_err("cap exceeded");
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert!(err.to_string().contains("limit reached"));

        drop(first);
        assert!(try_acquire_connection_permit(&permits).is_ok());
    }

    /// Issue #569: a candidate that outlived its TTL is dropped and refused at
    /// approval, even when no further handshake has pruned it.
    #[tokio::test]
    async fn approve_consent_refuses_expired_entry() {
        let (_dir, server, state) = test_gate();
        let expired_at = now_secs() - PENDING_CONSENT_TTL_SECS - 1;
        let (key, item) = pending_item("expired-node", expired_at);
        state
            .pending_consent
            .write()
            .await
            .insert(key.clone(), item);

        let err = server
            .approve_consent(&key, TrustTier::Director)
            .await
            .expect_err("expired consent refused");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(err.to_string().contains("expired"), "{err}");
        assert!(
            state.pending_consent.read().await.is_empty(),
            "expired entry is dropped, not left for a retry"
        );
        assert!(server
            .approve_consent(&key, TrustTier::Director)
            .await
            .is_err());
    }

    /// The TTL check must not refuse a candidate still inside its window.
    #[tokio::test]
    async fn approve_consent_accepts_fresh_entry() {
        let (_dir, server, state) = test_gate();
        let (key, item) = pending_item("fresh-node", now_secs());
        state
            .pending_consent
            .write()
            .await
            .insert(key.clone(), item);

        let peer = server
            .approve_consent(&key, TrustTier::Director)
            .await
            .expect("fresh consent approved");
        assert_eq!(peer.node_id, key);
        assert_eq!(peer.trust_tier, TrustTier::Director);
        assert!(state.pending_consent.read().await.is_empty());
    }
}
