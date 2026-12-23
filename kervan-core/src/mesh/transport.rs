// TCP Transport Server, Client & Connection Management (Plan 23A)
//
// Invariant: Multiplexed async TCP transport over Tokio. Handles Noise XX handshakes,
// First-Encounter Consent Gate quarantine, wire scrubbing, and bidirectional frame streaming.

use super::beacon_diagnostics::sanitize_alias;
pub use super::consent_gate::PendingConsentItem;
use super::consent_gate::{
    admit_pending_consent, resolve_pending_identifier, try_acquire_connection_permit,
    PendingConsentMap,
};
use super::framing::MeshFrameType;
use super::handshake_io::{read_exact_pre_auth_frame, write_pre_auth_frame};
use super::identity::NodeIdentity;
use super::noise::{
    build_initiator, build_responder, compute_sas_code, evaluate_inbound_hello,
    evaluate_remote_hello, HandshakeHello, HandshakeOutcome, NoiseSession,
};
use super::peers::{normalize_allowed_projects, MeshPeer, PeerRegistry, TrustTier};
use super::wire_scrubber::WireScrubber;
use crate::config::MeshConfig;
use crate::utils::time::now_secs;
use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, RwLock};
use tracing::{debug, info, trace, warn};

/// Maximum duration allowed for an individual frame-level handshake exchange step (10s).
pub const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum cumulative duration allowed for the entire mutual handshake (30s).
pub const HANDSHAKE_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum lifetime of a pending consent entry (issue #413): an unapproved
/// candidate held at the Consent Gate expires after 10 minutes and must
/// re-handshake. Pruned synchronously on every insert.
pub const PENDING_CONSENT_TTL_SECS: u64 = 600;

pub struct MeshServerState {
    pub identity: NodeIdentity,
    pub local_listen_port: u16,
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

impl MeshServerState {
    /// Records a Consent Gate candidate: insert-time maintenance (issue
    /// #413) prunes expired candidates and enforces the capacity bound
    /// (`mesh.max_peers`) by evicting the oldest, under one write
    /// acquisition so concurrent first-encounters cannot slip past the
    /// bound. Shared by the inbound responder path and the outbound pair
    /// path (`mesh_pair.rs`): a candidate the CLI advertises as
    /// approvable must actually be recorded locally (#1300). The Noise
    /// session is deliberately NOT retained (issue #446): approval
    /// re-establishes via the pinned reconnect path instead of inserting
    /// a stream-less "active" session.
    pub async fn record_pending_consent(&self, item: PendingConsentItem) {
        let mut pending = self.pending_consent.write().await;
        let evicted = admit_pending_consent(
            &mut pending,
            self.pending_consent_ttl_secs,
            self.pending_consent_max,
            item.created_at,
        );
        for evicted_node in &evicted {
            debug!(
                "[mesh] Consent Gate candidate '{evicted_node}' evicted (expired or capacity bound)"
            );
        }
        pending.insert(item.candidate_peer.node_id.clone(), item);
    }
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
            local_listen_port: local_addr.port(),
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
        self.approve_consent_with_projects(node_id, trust_tier, None)
            .await
    }

    /// Operator Consent Gate approval with optional explicit project allowlist (#918).
    /// When `allowed_projects` is `None`, the candidate's default `[]` (deny-all) is kept.
    pub async fn approve_consent_with_projects(
        &self,
        node_id: &str,
        trust_tier: TrustTier,
        allowed_projects: Option<Vec<String>>,
    ) -> Result<MeshPeer, io::Error> {
        let item_opt = self.state.pending_consent.write().await.remove(node_id);
        let item = item_opt.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No pending consent found for node")
        })?;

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
        if let Some(projs) = allowed_projects {
            peer.allowed_projects = normalize_allowed_projects(projs);
        }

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
        self.approve_consent_flexible_with_projects(identifier, trust_tier, None)
            .await
    }

    /// Operator Consent Gate approval by SAS PIN, URN, alias, or node ID with project scope (#918).
    pub async fn approve_consent_flexible_with_projects(
        &self,
        identifier: &str,
        trust_tier: TrustTier,
        allowed_projects: Option<Vec<String>>,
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
        self.approve_consent_with_projects(&node_id, trust_tier, allowed_projects)
            .await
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
            self.sever_live_peer(&peer.node_id).await;
        }
        Ok(blocked)
    }

    /// Drops any active session and severs live router/bridge state for `node_id` (#746).
    async fn sever_live_peer(&self, node_id: &str) {
        self.state.active_sessions.write().await.remove(node_id);
        if let Some(router) = self.state.stream_router.read().await.clone() {
            router.disconnect_peer(node_id).await;
        }
        if let Some(bridge) = self.state.event_bridge.read().await.clone() {
            bridge.unregister_peer(node_id).await;
        }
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
            self.sever_live_peer(&peer_id).await;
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

    /// Updates an existing peer's allowed project list (#918).
    ///
    /// The registry is cloned under the (write) lock and released before any
    /// disk I/O: `set_projects` persists synchronously, so running it while
    /// holding the daemon's registry lock would block every reader (AGENTS.md
    /// §3.D). Persistence happens on a blocking worker, then the shared
    /// registry is refreshed from disk and the peer is revalidated.
    pub async fn set_peer_projects(
        &self,
        query: &str,
        projects: Vec<String>,
    ) -> Result<Option<MeshPeer>, io::Error> {
        crate::mesh::refresh_registry(&self.state.registry).await;
        let (snapshot, updated) = {
            let mut reg = self.state.registry.write().await;
            let Some(updated) = reg.apply_projects_update(query, projects) else {
                return Ok(None);
            };
            (reg.clone(), updated)
        };

        // The snapshot already carries the mutation; persist on a blocking
        // worker with no registry lock held.
        let saved = tokio::task::spawn_blocking(move || {
            let mut reg = snapshot;
            reg.save_to_disk()
        })
        .await
        .map_err(io::Error::other)?;
        saved?;

        // Revalidation: refresh from disk without holding the lock during I/O,
        // then confirm the shared registry still carries the persisted value.
        crate::mesh::refresh_registry(&self.state.registry).await;
        let reg = self.state.registry.read().await;
        if reg.get_peer(&updated.node_id) != Some(&updated) {
            return Err(io::Error::other(format!(
                "peer '{}' changed concurrently while saving projects; retry the update",
                sanitize_alias(&updated.alias)
            )));
        }
        Ok(Some(updated))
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
        Self::connect_stream_with_listen_port(endpoint, identity, registry, None).await
    }

    /// Connects to a remote peer endpoint while advertising `local_listen_port`
    /// inside the encrypted handshake hello (#918).
    #[tracing::instrument(skip_all, fields(endpoint = %endpoint))]
    pub async fn connect_stream_with_listen_port(
        endpoint: &str,
        identity: &NodeIdentity,
        registry: Arc<RwLock<PeerRegistry>>,
        local_listen_port: Option<u16>,
    ) -> Result<(HandshakeOutcome, Option<TcpStream>), io::Error> {
        tokio::time::timeout(
            HANDSHAKE_TOTAL_TIMEOUT,
            Self::connect_stream_inner(endpoint, identity, registry, local_listen_port),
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
        local_listen_port: Option<u16>,
    ) -> Result<(HandshakeOutcome, Option<TcpStream>), io::Error> {
        debug!("[mesh] Handshake initiator connecting to '{endpoint}'");
        let mut stream = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, TcpStream::connect(endpoint))
            .await
            .map_err(|_| {
                warn!("[mesh] Initiator TCP connect timed out dialing '{endpoint}'");
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Connect timeout to '{endpoint}'"),
                )
            })??;

        let mut initiator =
            build_initiator(identity).map_err(|e| io::Error::other(e.to_string()))?;

        // 1. Send Handshake Message 1 (-> e)
        let mut msg1_buf = [0u8; 1024];
        let len1 = initiator
            .write_message(&[], &mut msg1_buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        write_pre_auth_frame(
            &mut stream,
            MeshFrameType::Handshake,
            msg1_buf[..len1].to_vec(),
        )
        .await?;
        trace!("[mesh] Initiator sent handshake msg1 ({len1} B) to '{endpoint}'");

        // 2. Receive Handshake Message 2 (<- e, ee, s, es + Hello)
        let frame2 = tokio::time::timeout(
            HANDSHAKE_STEP_TIMEOUT,
            read_exact_pre_auth_frame(&mut stream),
        )
        .await
        .map_err(|_| {
            warn!("[mesh] Initiator step timeout awaiting msg2 from '{endpoint}'");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting msg2 from '{endpoint}'"),
            )
        })??
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Connection closed"))?;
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
            sanitize_alias(&hello.alias),
            hello.node_urn
        );

        // 3. Send Handshake Message 3 (-> s, se + Hello)
        let (_, local_pub) = identity.derive_noise_static_keypair();
        let my_hello =
            HandshakeHello::create_with_listen_port(identity, &local_pub, local_listen_port)
                .map_err(|e| io::Error::other(e.to_string()))?;
        let hello_json =
            serde_json::to_vec(&my_hello).map_err(|e| io::Error::other(e.to_string()))?;

        let mut msg3_buf = [0u8; 4096];
        let len3 = initiator
            .write_message(&hello_json, &mut msg3_buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        write_pre_auth_frame(
            &mut stream,
            MeshFrameType::Handshake,
            msg3_buf[..len3].to_vec(),
        )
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
            sanitize_alias(&peer.alias)
        );

        let session = NoiseSession::new(transport, peer.clone());

        // 4. Await Server Handshake Confirmation / Consent Signal / Error
        let conf_frame = tokio::time::timeout(
            HANDSHAKE_STEP_TIMEOUT,
            read_exact_pre_auth_frame(&mut stream),
        )
        .await
        .map_err(|_| {
            warn!("[mesh] Initiator step timeout awaiting confirmation from '{endpoint}'");
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Timeout awaiting confirmation from '{endpoint}'"),
            )
        })??
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Connection closed by remote peer",
            )
        })?;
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
                sanitize_alias(&peer.alias)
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
                sanitize_alias(&peer.alias),
                peer.node_urn
            );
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
    mut stream: TcpStream,
    remote_addr: SocketAddr,
    state: Arc<MeshServerState>,
) -> Result<(), io::Error> {
    debug!("[mesh] Handshake responder accepted incoming connection from {remote_addr}");
    let mut responder =
        build_responder(&state.identity).map_err(|e| io::Error::other(e.to_string()))?;

    // 1. Receive Handshake Message 1 (-> e)
    let frame1 = tokio::time::timeout(
        HANDSHAKE_STEP_TIMEOUT,
        read_exact_pre_auth_frame(&mut stream),
    )
    .await
    .map_err(|_| {
        warn!("[mesh] Responder step timeout awaiting msg1 from {remote_addr}");
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Timeout awaiting msg1 from {remote_addr}"),
        )
    })??
    .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on handshake"))?;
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
    let my_hello = HandshakeHello::create_with_listen_port(
        &state.identity,
        &local_pub,
        Some(state.local_listen_port),
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    let hello_json = serde_json::to_vec(&my_hello).map_err(|e| io::Error::other(e.to_string()))?;

    let mut msg2_buf = [0u8; 4096];
    let len2 = responder
        .write_message(&hello_json, &mut msg2_buf)
        .map_err(|e| io::Error::other(e.to_string()))?;
    write_pre_auth_frame(
        &mut stream,
        MeshFrameType::Handshake,
        msg2_buf[..len2].to_vec(),
    )
    .await?;
    trace!("[mesh] Responder sent handshake msg2 ({len2} B) to {remote_addr}");

    // 3. Receive Handshake Message 3 (-> s, se + Hello)
    let frame3 = tokio::time::timeout(
        HANDSHAKE_STEP_TIMEOUT,
        read_exact_pre_auth_frame(&mut stream),
    )
    .await
    .map_err(|_| {
        warn!("[mesh] Responder step timeout awaiting msg3 from {remote_addr}");
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Timeout awaiting msg3 from {remote_addr}"),
        )
    })??
    .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "EOF on msg 3"))?;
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
        sanitize_alias(&remote_hello.alias),
        remote_hello.node_urn
    );

    let sas_code = compute_sas_code(responder.get_handshake_hash());
    let transport = responder
        .into_transport_mode()
        .map_err(|e| io::Error::other(e.to_string()))?;

    debug!(
        "[mesh] Responder evaluating remote hello for '{}' ({})",
        sanitize_alias(&remote_hello.alias),
        remote_hello.node_urn
    );
    let eval_result = {
        let reg = state.registry.read().await;
        evaluate_inbound_hello(&remote_hello, &reg, remote_addr, &remote_static)
    };

    let (peer, is_first_encounter) = match eval_result {
        Ok(res) => res,
        Err(e) => {
            let err_text = e.to_string();
            let scrubbed_err = state.scrubber.scrub_text(&err_text);
            warn!(
                "[mesh] Responder rejected connection from '{}': {err_text}",
                sanitize_alias(&remote_hello.alias)
            );
            let _ = write_pre_auth_frame(
                &mut stream,
                MeshFrameType::Error,
                scrubbed_err.as_bytes().to_vec(),
            )
            .await;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, err_text));
        }
    };
    debug!(
        "[mesh] Responder evaluated peer '{}': first_encounter={is_first_encounter}",
        sanitize_alias(&peer.alias)
    );

    let session = Arc::new(NoiseSession::new(transport, peer.clone()));

    if is_first_encounter {
        let item = PendingConsentItem {
            candidate_peer: peer.clone(),
            sas_code,
            remote_addr: remote_addr.to_string(),
            created_at: now_secs(),
        };
        // Insert-time maintenance (issue #413) lives in
        // `record_pending_consent` so the outbound pair path records the
        // exact same bounded semantics (#1300).
        state.record_pending_consent(item).await;

        // Notify client of quarantined Consent Gate status
        let ack = session
            .encrypt(b"PENDING_CONSENT")
            .map_err(|e| io::Error::other(e.to_string()))?;
        write_pre_auth_frame(&mut stream, MeshFrameType::ConsentSignal, ack).await?;

        info!(
            "[mesh] First encounter connection from '{}' placed in Consent Gate",
            sanitize_alias(&peer.alias)
        );
    } else {
        debug!(
            "[mesh] Responder inserting session for peer '{}' into active_sessions",
            sanitize_alias(&peer.alias)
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
        write_pre_auth_frame(&mut stream, MeshFrameType::ConsentSignal, ack).await?;

        info!(
            "[mesh] Established zero-touch session with trusted peer '{}'",
            sanitize_alias(&peer.alias)
        );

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
                sanitize_alias(&peer.alias)
            );
        } else {
            debug!(
                "[mesh] No stream router configured; established connection from peer '{}' carries no frame service",
                sanitize_alias(&peer.alias)
            );
        }
    }

    Ok(())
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
            local_listen_port: 0,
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
