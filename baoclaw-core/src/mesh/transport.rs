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

/// Maximum duration allowed for an individual frame-level handshake exchange step (10s).
pub const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum cumulative duration allowed for the entire mutual handshake (30s).
pub const HANDSHAKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Candidate peer awaiting operator Consent Gate approval.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingConsentItem {
    pub candidate_peer: MeshPeer,
    pub sas_code: String,
    pub remote_addr: String,
    pub created_at: u64,
}

pub type PendingConsentMap = HashMap<String, (PendingConsentItem, Arc<NoiseSession>)>;

pub struct MeshServerState {
    pub identity: NodeIdentity,
    pub registry: Arc<RwLock<PeerRegistry>>,
    pub scrubber: Arc<WireScrubber>,
    pub pending_consent: Arc<RwLock<PendingConsentMap>>,
    pub active_sessions: Arc<RwLock<HashMap<String, Arc<NoiseSession>>>>,
    pub event_bridge: Arc<RwLock<Option<Arc<super::bridge::MeshEventBridge>>>>,
    /// Multi-stream inbound router (Streams 0x03/0x05/0x07). When set it owns
    /// every established peer connection; the event-bridge-only fallback
    /// below applies only when no router was configured.
    pub stream_router: Arc<RwLock<Option<Arc<super::router::MeshStreamRouter>>>>,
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
        scrubber: WireScrubber,
    ) -> Result<Self, io::Error> {
        let bind_str = format!("{}:{}", config.bind_addr, config.listen_port);
        let listener = TcpListener::bind(&bind_str).await?;
        let local_addr = listener.local_addr()?;

        let state = Arc::new(MeshServerState {
            identity,
            registry: registry.into_shared_registry(),
            scrubber: Arc::new(scrubber),
            pending_consent: Arc::new(RwLock::new(HashMap::new())),
            active_sessions: Arc::new(RwLock::new(HashMap::new())),
            event_bridge: Arc::new(RwLock::new(None)),
            stream_router: Arc::new(RwLock::new(None)),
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
                                let c_state = s_state.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = handle_incoming_connection(stream, remote_addr, c_state).await {
                                        eprintln!("[mesh] Connection error from {remote_addr}: {e}");
                                    }
                                });
                            }
                            Err(e) => {
                                eprintln!("[mesh] Accept error: {e}");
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

    /// Operator Consent Gate approval: pins the peer and activates session.
    pub async fn approve_consent(
        &self,
        node_id: &str,
        trust_tier: TrustTier,
    ) -> Result<MeshPeer, io::Error> {
        let item_opt = self.state.pending_consent.write().await.remove(node_id);
        let (item, session) = item_opt.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No pending consent found for node")
        })?;

        let mut peer = item.candidate_peer;
        peer.trust_tier = trust_tier;

        {
            crate::mesh::refresh_registry(&self.state.registry).await;
            let mut reg = self.state.registry.write().await;
            reg.pin_peer(peer.clone())?;
        }

        self.state
            .active_sessions
            .write()
            .await
            .insert(peer.node_id.clone(), session);

        Ok(peer)
    }

    /// Operator Consent Gate rejection: drops pending session.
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
            .map(|(item, _)| item.clone())
            .collect()
    }

    /// Looks up pending consent item by SAS PIN, node URN, alias, or node ID.
    pub async fn find_pending_node_id(&self, identifier: &str) -> Option<String> {
        let q = identifier.trim();
        let stripped = q.strip_prefix("urn:baoclaw:node:").unwrap_or(q);
        let pending = self.state.pending_consent.read().await;

        for (node_id, (item, _)) in pending.iter() {
            if item.sas_code == q
                || node_id == stripped
                || item.candidate_peer.node_urn == q
                || item.candidate_peer.alias.eq_ignore_ascii_case(q)
                || (stripped.len() >= 8 && node_id.starts_with(stripped))
            {
                return Some(node_id.clone());
            }
        }
        None
    }

    /// Operator Consent Gate approval by SAS PIN, URN, alias, or node ID.
    pub async fn approve_consent_flexible(
        &self,
        identifier: &str,
        trust_tier: TrustTier,
    ) -> Result<MeshPeer, io::Error> {
        let node_id = self.find_pending_node_id(identifier).await.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("No pending consent found matching '{identifier}'"),
            )
        })?;
        self.approve_consent(&node_id, trust_tier).await
    }

    /// Operator Consent Gate rejection by SAS PIN, URN, alias, or node ID.
    pub async fn reject_consent_flexible(&self, identifier: &str) -> bool {
        if let Some(node_id) = self.find_pending_node_id(identifier).await {
            self.reject_consent(&node_id).await
        } else {
            false
        }
    }

    /// Blocks a peer by query, sets tier to Untrusted, and severs any active session.
    pub async fn block_peer(&self, query: &str) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        let blocked = {
            let mut reg = self.state.registry.write().await;
            reg.block_peer(query)?
        };
        if let Some(ref peer) = blocked {
            // Immediately drop active session to sever connection
            self.state
                .active_sessions
                .write()
                .await
                .remove(&peer.node_id);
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
            eprintln!(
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
        eprintln!("[mesh] Handshake initiator connecting to '{endpoint}'");
        let stream = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, TcpStream::connect(endpoint))
            .await
            .map_err(|_| {
                eprintln!("[mesh] Initiator TCP connect timed out dialing '{endpoint}'");
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Connect timeout to '{endpoint}'"),
                )
            })??;
        let mut framed = Framed::new(stream, MeshFrameCodec);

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
        eprintln!("[mesh] Initiator sent handshake msg1 ({len1} B) to '{endpoint}'");

        // 2. Receive Handshake Message 2 (<- e, ee, s, es + Hello)
        let frame2 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
            .await
            .map_err(|_| {
                eprintln!("[mesh] Initiator step timeout awaiting msg2 from '{endpoint}'");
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
        eprintln!(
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
            .ok_or_else(|| io::Error::other("Missing remote static key"))?;
        hello
            .verify(remote_static)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
        eprintln!(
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
        eprintln!("[mesh] Initiator sent handshake msg3 ({len3} B) to '{endpoint}'");

        let sas_code = compute_sas_code(initiator.get_handshake_hash());
        let transport = initiator
            .into_transport_mode()
            .map_err(|e| io::Error::other(e.to_string()))?;

        let (peer, is_first_encounter) = {
            let reg = registry.read().await;
            evaluate_remote_hello(&hello, &reg, Some(endpoint))
                .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?
        };
        eprintln!(
            "[mesh] Initiator evaluated peer '{}': first_encounter={is_first_encounter}",
            peer.alias
        );

        let session = NoiseSession::new(transport, peer.clone());

        // 4. Await Server Handshake Confirmation / Consent Signal / Error
        let conf_frame = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
            .await
            .map_err(|_| {
                eprintln!("[mesh] Initiator step timeout awaiting confirmation from '{endpoint}'");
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
        eprintln!(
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
            eprintln!(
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
            eprintln!(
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
        eprintln!(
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
    eprintln!("[mesh] Handshake responder accepted incoming connection from {remote_addr}");
    let mut framed = Framed::new(stream, MeshFrameCodec);
    let mut responder =
        build_responder(&state.identity).map_err(|e| io::Error::other(e.to_string()))?;

    // 1. Receive Handshake Message 1 (-> e)
    let frame1 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
        .await
        .map_err(|_| {
            eprintln!("[mesh] Responder step timeout awaiting msg1 from {remote_addr}");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting msg1 from {remote_addr}"),
            )
        })?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on handshake"))??;
    eprintln!(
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
    eprintln!("[mesh] Responder sent handshake msg2 ({len2} B) to {remote_addr}");

    // 3. Receive Handshake Message 3 (-> s, se + Hello)
    let frame3 = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, framed.next())
        .await
        .map_err(|_| {
            eprintln!("[mesh] Responder step timeout awaiting msg3 from {remote_addr}");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting msg3 from {remote_addr}"),
            )
        })?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on msg 3"))??;
    eprintln!(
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
        .ok_or_else(|| io::Error::other("Missing remote static key"))?;
    remote_hello
        .verify(remote_static)
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?;
    eprintln!(
        "[mesh] Responder verified remote hello from '{}' ({})",
        remote_hello.alias, remote_hello.node_urn
    );

    let sas_code = compute_sas_code(responder.get_handshake_hash());
    let transport = responder
        .into_transport_mode()
        .map_err(|e| io::Error::other(e.to_string()))?;

    eprintln!(
        "[mesh] Responder evaluating remote hello for '{}' ({})",
        remote_hello.alias, remote_hello.node_urn
    );
    let eval_result = {
        let reg = state.registry.read().await;
        evaluate_remote_hello(&remote_hello, &reg, Some(&remote_addr.to_string()))
    };

    let (peer, is_first_encounter) = match eval_result {
        Ok(res) => res,
        Err(e) => {
            let err_text = e.to_string();
            eprintln!(
                "[mesh] Responder rejected connection from '{}': {err_text}",
                remote_hello.alias
            );
            let _ = framed
                .send(MeshFrame::new(
                    0,
                    MeshFrameType::Error,
                    err_text.as_bytes().to_vec(),
                ))
                .await;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, err_text));
        }
    };
    eprintln!(
        "[mesh] Responder evaluated peer '{}': first_encounter={is_first_encounter}",
        peer.alias
    );

    let session = Arc::new(NoiseSession::new(transport, peer.clone()));

    if is_first_encounter {
        let item = PendingConsentItem {
            candidate_peer: peer.clone(),
            sas_code,
            remote_addr: remote_addr.to_string(),
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };
        state
            .pending_consent
            .write()
            .await
            .insert(peer.node_id.clone(), (item, session.clone()));

        // Notify client of quarantined Consent Gate status
        let ack = session
            .encrypt(b"PENDING_CONSENT")
            .map_err(|e| io::Error::other(e.to_string()))?;
        framed
            .send(MeshFrame::new(0, MeshFrameType::ConsentSignal, ack))
            .await?;

        eprintln!(
            "[mesh] First encounter connection from '{}' placed in Consent Gate",
            peer.alias
        );
    } else {
        eprintln!(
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

        eprintln!(
            "[mesh] Established zero-touch session with trusted peer '{}'",
            peer.alias
        );

        let stream = framed.into_inner();
        let router_opt = state.stream_router.read().await.clone();
        if let Some(router) = router_opt {
            eprintln!(
                "[mesh] Responder attaching router stream for peer '{}'",
                peer.alias
            );
            router
                .attach(
                    peer.node_id.clone(),
                    session.clone(),
                    stream,
                    super::bridge::MeshSubscriptionFilter::all(),
                )
                .await;
        } else {
            eprintln!(
                "[mesh] No stream router configured; established connection from peer '{}' carries no frame service",
                peer.alias
            );
        }
    }

    Ok(())
}
