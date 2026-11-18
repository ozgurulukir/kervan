// Multi-Stream Inbound Router & Production Meta-Tool Dispatcher
//
// Invariants:
// 1. One reader task per peer connection routes inbound frames by stream id:
//    Stream 0x03 to the event bridge, Stream 0x04 to the agent mailbox (inbound
//    envelopes are gate-checked and acked; acks retire the sender's queue),
//    Stream 0x05 to pending-response correlation first and the MeshWorker
//    sandbox second, Stream 0x07 to the DistributedAbortHandler, and Stream
//    0x08 to the federated search leg (inbound requests are served from the
//    local search closure; inbound responses resolve pending scatter queries).
//    A single writer task drains the per-peer outbound channel, so exactly one
//    task ever writes to the socket.
// 2. Outbound meta-tool RPCs correlate responses by `call_id` and are bounded
//    by a dispatch timeout; inbound results are only accepted for pending
//    calls (anti-replay at the transport layer, in addition to envelope
//    verification at the caller). Outbound federated-search queries correlate
//    responses by `request_id` under the same pending-call contract.
// 3. Inbound execution requests are gated structurally on EVERY request
//    (issue #412): the caller must be a pinned peer at or above
//    `MIN_INBOUND_EXECUTION_TIER`, and a declared `project_slug` must pass the
//    tenant boundary (`peer.allows_project`, fail-closed). Refused requests
//    and executed ones each emit a `remote_tool.executed` audit event.
//    Inbound federated-search requests from peers absent from the pinned
//    registry are dropped, and per-item project filtering plus secret
//    scrubbing happen on the answering node before any bytes leave it.
// 4. Worker execution failures are answered with signed error envelopes so
//    the caller's attestation contract stays intact end-to-end.

use super::abort::{DistributedAbortHandler, DistributedAbortSignal};
use super::attestation::ToolAttestationEnvelope;
use super::bridge::{MeshEventBridge, MeshSubscriptionFilter};
use super::cas::{
    decode_chunk, encode_chunk, extract_project_from_urn, peer_allows_all_projects,
    peer_allows_urn, ArtifactChunkFrame, CasAck, CasServeHandler, CasStagingReceiver, CasStore,
    CasTransferError, ChunkOutcome, FetchArtifactRequest, CAS_CHUNK_SIZE, CAS_MAX_TRANSFER_BYTES,
};
use super::events_feed::{emit_global, EventKind, FeedEvent};
use super::framing::{
    MeshFrame, MeshFrameCodec, MeshFrameType, ABORT_SIGNAL_STREAM_ID, AGENT_MAILBOX_STREAM_ID,
    CAS_STREAM_ID, EVENT_BUS_STREAM_ID, FEDERATED_SEARCH_STREAM_ID, META_TOOL_STREAM_ID,
};
use super::identity::NodeIdentity;
use super::mailbox::{
    AgentMailbox, MailboxAck, MailboxEnvelope, MailboxError, MailboxWireDispatcher,
};
use super::noise::{HandshakeOutcome, NoiseSession};
use super::peers::{MeshPeer, PeerRegistry, TrustTier};
use super::search::{
    FederatedSearchDispatcher, FederatedSearchHandler, FederatedSearchRequest,
    FederatedSearchResponse, FederatedSearchScatter, UnifiedSearchResultItem,
};
use super::transport::MeshClient;
use super::worker::MeshWorker;
use crate::tools::builtins::remote_proxy::{
    MetaToolRpcRequest, MetaToolRpcResponse, RemoteToolDispatcher,
};
use crate::tools::trait_def::{ToolContext, ToolError, ToolResult};
use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify, RwLock, Semaphore};
use tokio_util::codec::Framed;

/// Default wall-clock ceiling for one cross-host meta-tool call (sub-agent
/// runs are long; the caller-side abort frame is the early-exit path).
pub const DEFAULT_META_TOOL_TIMEOUT_SECS: u64 = 30 * 60;

/// Minimum trust tier a pinned peer needs to drive ANY inbound meta-tool
/// execution on this node (issue #412). Remote execution spawns a full agent
/// with the host's non-excluded toolbelt, so `Observer` (read-only telemetry)
/// and `Worker` (executes tasks *assigned to it*) do not qualify; the mailbox
/// path gates by per-kind `min_tier`, this path gates by one execution floor.
pub const MIN_INBOUND_EXECUTION_TIER: TrustTier = TrustTier::Director;

/// Minimum trust tier a pinned peer needs to issue an inbound federated
/// search (issue #448). Observers receive cross-project scans without the
/// execution-tier contract that justifies them, so they are refused; the
/// per-item project and viewer-tier filters still apply to everyone.
pub const MIN_INBOUND_SEARCH_TIER: TrustTier = TrustTier::Worker;

/// Default cap on concurrently executing inbound frame handlers (mailbox
/// envelopes, federated search, CAS fetch; issue #448). Each handler does
/// blocking-pool I/O or a cross-project scan, so a pinned peer must not be
/// able to fan out arbitrarily many at once. Configured via
/// `mesh.inbound_concurrency`; additional frames are refused with a
/// negative ack.
pub const DEFAULT_INBOUND_HANDLER_CONCURRENCY: usize = 8;

/// Cap on the initiator-side pending CAS transfer map per peer (issue #448):
/// a caller may not accumulate unbounded half-open transfers against one
/// peer. Beyond the cap the local fetch fails fast instead of inserting.
pub const MAX_PENDING_CAS_PER_PEER: usize = 8;

/// Async local-search closure answering inbound federated queries. The daemon
/// binds this to the same memory/catalog layers [`crate::tools::builtins::UnifiedSearchTool`]
/// uses, so peers receive exactly what a local searcher would see.
pub type LocalFederatedSearch = Arc<
    dyn Fn(FederatedSearchRequest) -> BoxFuture<'static, Vec<UnifiedSearchResultItem>>
        + Send
        + Sync,
>;

struct PendingCall {
    tx: oneshot::Sender<Result<MetaToolRpcResponse, ToolError>>,
    node_id: String,
}

struct PendingSearch {
    tx: oneshot::Sender<FederatedSearchResponse>,
    node_id: String,
}

/// In-flight CAS deliverable transfer awaiting streaming chunks from a peer.
struct PendingCas {
    tx: oneshot::Sender<Result<std::path::PathBuf, CasTransferError>>,
    node_id: String,
    store: Arc<CasStore>,
    staging: Arc<Mutex<CasStagingReceiver>>,
}

/// Removes its pending search entry unless disarmed after a successful
/// response, so a timed-out or cancelled scatter cannot leak the slot.
struct PendingSearchGuard {
    pending: Arc<Mutex<HashMap<String, PendingSearch>>>,
    request_id: String,
    armed: bool,
}

impl Drop for PendingSearchGuard {
    fn drop(&mut self) {
        if self.armed {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.request_id);
        }
    }
}

#[derive(Clone)]
struct PeerConnection {
    session: Arc<NoiseSession>,
    tx: mpsc::Sender<MeshFrame>,
}

/// Per-connection stream multiplexer doubling as the production
/// [`RemoteToolDispatcher`] over Fleet Mesh Stream 0x05.
pub struct MeshStreamRouter {
    identity: NodeIdentity,
    registry: Arc<RwLock<PeerRegistry>>,
    bridge: RwLock<Option<Arc<MeshEventBridge>>>,
    worker: RwLock<Option<Arc<MeshWorker>>>,
    abort: DistributedAbortHandler,
    sandbox_base: Option<PathBuf>,
    search_scatter: RwLock<Option<Arc<FederatedSearchScatter>>>,
    search_handler: RwLock<Option<Arc<FederatedSearchHandler>>>,
    search_local: RwLock<Option<LocalFederatedSearch>>,
    cas_store: RwLock<Option<Arc<CasStore>>>,
    cas_serve: RwLock<Option<Arc<CasServeHandler>>>,
    cas_max_bytes: RwLock<usize>,
    mailbox: RwLock<Option<Arc<AgentMailbox>>>,
    /// Global cap on concurrently executing inbound frame handlers
    /// (mailbox envelope, federated search, CAS fetch; issue #448). Frames
    /// beyond the cap are refused with a negative ack instead of spawning.
    /// `RwLock`d because the cap is replaceable at startup via
    /// `set_inbound_concurrency` without `&mut self`.
    inbound_permits: RwLock<Arc<Semaphore>>,
    pending: Mutex<HashMap<String, PendingCall>>,
    pending_searches: Arc<Mutex<HashMap<String, PendingSearch>>>,
    pending_cas: Mutex<HashMap<String, PendingCas>>,
    connections: Mutex<HashMap<String, PeerConnection>>,
    dial_lock: tokio::sync::Mutex<()>,
    shutdown_notify: Arc<Notify>,
}

impl MeshStreamRouter {
    /// Creates a router. The bridge slot is filled via [`set_bridge`] before
    /// peers attach; `sandbox_base` is the cwd handed to inbound worker
    /// executions (remote agents never see caller paths).
    pub fn new(
        identity: NodeIdentity,
        registry: Arc<RwLock<PeerRegistry>>,
        worker: Option<Arc<MeshWorker>>,
        sandbox_base: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            identity,
            registry,
            bridge: RwLock::new(None),
            worker: RwLock::new(worker),
            abort: DistributedAbortHandler::new(),
            sandbox_base,
            search_scatter: RwLock::new(None),
            search_handler: RwLock::new(None),
            search_local: RwLock::new(None),
            cas_store: RwLock::new(None),
            cas_serve: RwLock::new(None),
            cas_max_bytes: RwLock::new(CAS_MAX_TRANSFER_BYTES),
            mailbox: RwLock::new(None),
            inbound_permits: RwLock::new(Arc::new(Semaphore::new(
                DEFAULT_INBOUND_HANDLER_CONCURRENCY,
            ))),
            pending: Mutex::new(HashMap::new()),
            pending_searches: Arc::new(Mutex::new(HashMap::new())),
            pending_cas: Mutex::new(HashMap::new()),
            connections: Mutex::new(HashMap::new()),
            dial_lock: tokio::sync::Mutex::new(()),
            shutdown_notify: Arc::new(Notify::new()),
        })
    }

    /// Binds the Fleet Event Bus bridge whose Stream 0x03 frames this router
    /// ingests and whose outbound events share the per-peer channel.
    pub async fn set_bridge(&self, bridge: Arc<MeshEventBridge>) {
        *self.bridge.write().await = Some(bridge);
    }

    /// Replaces the inbound execution sandbox.
    pub async fn set_worker(&self, worker: Option<Arc<MeshWorker>>) {
        *self.worker.write().await = worker;
    }

    /// Binds the federated search leg: inbound Stream 0x08 queries are served
    /// by `handler` over `local_search` results, and outbound scatter queries
    /// register a per-peer [`MeshSearchDispatcher`] on `scatter` as peers
    /// attach. All three slots are required for the leg to be active.
    pub async fn set_search_leg(
        &self,
        handler: Arc<FederatedSearchHandler>,
        scatter: Arc<FederatedSearchScatter>,
        local_search: LocalFederatedSearch,
    ) {
        *self.search_handler.write().await = Some(handler);
        *self.search_scatter.write().await = Some(scatter);
        *self.search_local.write().await = Some(local_search);
    }

    /// Binds the CAS deliverable-transfer leg (Stream 0x06). Inbound fetch
    /// requests are served from `serve`, verified transfers are promoted into
    /// `store`, and `max_bytes` bounds per-transfer size. All slots are required
    /// for the leg to be active.
    pub async fn set_cas_leg(
        &self,
        store: Arc<CasStore>,
        serve: Arc<CasServeHandler>,
        max_bytes: usize,
    ) {
        *self.cas_store.write().await = Some(store);
        *self.cas_serve.write().await = Some(serve);
        *self.cas_max_bytes.write().await = max_bytes;
    }

    /// Replaces the inbound handler concurrency cap (issue #448). A value of
    /// 0 keeps the default: an unbounded inbound spawn surface is not an
    /// offered configuration.
    pub async fn set_inbound_concurrency(&self, max_concurrent: usize) {
        let cap = if max_concurrent == 0 {
            DEFAULT_INBOUND_HANDLER_CONCURRENCY
        } else {
            max_concurrent
        };
        *self.inbound_permits.write().await = Arc::new(Semaphore::new(cap));
    }

    /// Claims one inbound-handler permit, failing when the concurrency cap is
    /// saturated (issue #448). The caller spawns its handler only on `Some`
    /// and holds the permit for the handler's lifetime; on `None` the frame
    /// is refused with a stream-appropriate negative ack.
    async fn claim_inbound_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.inbound_permits
            .read()
            .await
            .clone()
            .try_acquire_owned()
            .ok()
    }

    /// Test/ops probe: whether one more inbound frame handler could run
    /// right now (true = under the cap).
    pub async fn has_inbound_capacity(&self) -> bool {
        self.inbound_permits.read().await.available_permits() > 0
    }

    /// Binds the store-and-forward agent mailbox leg (Stream 0x04) and installs
    /// this router as its wire dispatcher, so queued envelopes flush and acks
    /// retire queue entries over live connections.
    pub async fn set_mailbox_leg(self: &Arc<Self>, mailbox: Arc<AgentMailbox>) {
        mailbox
            .set_wire_dispatcher(Arc::new(MeshMailboxDispatcher::new(self.clone())))
            .await;
        *self.mailbox.write().await = Some(mailbox);
    }

    /// Returns the bound mailbox leg, if any.
    pub async fn mailbox(&self) -> Option<Arc<AgentMailbox>> {
        self.mailbox.read().await.clone()
    }

    /// Abort handle shared with inbound executions.
    pub fn abort_handler(&self) -> &DistributedAbortHandler {
        &self.abort
    }

    /// Attaches an established duplex connection: registers the peer channel
    /// with the bridge, then spawns the single writer and the routing reader.
    pub async fn attach(
        self: &Arc<Self>,
        peer_node_id: String,
        session: Arc<NoiseSession>,
        stream: TcpStream,
        local_filter: MeshSubscriptionFilter,
    ) {
        let (tx, rx) = mpsc::channel::<MeshFrame>(1024);
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer_node_id.clone(),
                PeerConnection {
                    session: session.clone(),
                    tx: tx.clone(),
                },
            );

        if let Some(ref bridge) = self.bridge.read().await.clone() {
            bridge
                .register_peer_channel(
                    peer_node_id.clone(),
                    session.clone(),
                    tx.clone(),
                    local_filter,
                )
                .await;
        }

        if let Some(ref scatter) = self.search_scatter.read().await.clone() {
            scatter
                .register_peer(
                    &peer_node_id,
                    Arc::new(MeshSearchDispatcher::new(self.clone())),
                )
                .await;
        }

        self.flush_mailbox_on_connect(&peer_node_id).await;

        self.spawn_conn_tasks(&peer_node_id, &session, rx, stream);
    }

    /// Connect-time mailbox hook: retransmit the peer's queued envelopes
    /// (store-and-forward at-least-once) and drain the local inbox so a
    /// reconnect turns queued mail into a reasoning session.
    async fn flush_mailbox_on_connect(&self, peer_node_id: &str) {
        if let Some(ref mailbox) = self.mailbox.read().await.clone() {
            let outcome = mailbox.on_peer_connected(peer_node_id).await;
            if outcome.flushed > 0 || outcome.delivered > 0 {
                eprintln!(
                    "[mesh-router] mailbox: flushed {} queued envelope(s) to '{peer_node_id}', drained {} inbound",
                    outcome.flushed, outcome.delivered
                );
            }
        }
    }

    fn spawn_conn_tasks(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        rx: mpsc::Receiver<MeshFrame>,
        stream: TcpStream,
    ) {
        let framed = Framed::new(stream, MeshFrameCodec);
        let (mut sink, mut reader) = framed.split();

        // Writer task: the only writer to this socket.
        let w_notify = self.shutdown_notify.clone();
        tokio::spawn(async move {
            let mut rx = rx;
            loop {
                tokio::select! {
                    _ = w_notify.notified() => break,
                    frame = rx.recv() => {
                        match frame {
                            Some(f) => {
                                if sink.send(f).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        });

        // Reader task: multiplex inbound frames by stream id.
        let r_self = self.clone();
        let r_id = node_id.to_string();
        let r_session = session.clone();
        let r_notify = self.shutdown_notify.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = r_notify.notified() => break,
                    frame = reader.next() => {
                        match frame {
                            Some(Ok(f)) => r_self.route_frame(&r_id, &r_session, f).await,
                            _ => break,
                        }
                    }
                }
            }
            r_self.handle_disconnect(&r_id).await;
        });
    }

    async fn handle_disconnect(self: Arc<Self>, node_id: &str) {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(node_id);
        let stale: Vec<String> = {
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending
                .iter()
                .filter(|(_, c)| c.node_id == node_id)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for call_id in stale {
            if let Some(p) = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&call_id)
            {
                let _ = p.tx.send(Err(ToolError::ExecutionFailed(format!(
                    "Mesh connection to peer '{node_id}' dropped while call '{call_id}' was in flight"
                ))));
            }
        }
        let stale_searches: Vec<String> = {
            let pending = self
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending
                .iter()
                .filter(|(_, s)| s.node_id == node_id)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for request_id in stale_searches {
            if let Some(p) = self
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id)
            {
                let _ = p.tx.send(FederatedSearchResponse {
                    request_id,
                    peer_node_id: node_id.to_string(),
                    peer_alias: String::new(),
                    results: Vec::new(),
                    execution_ms: 0,
                });
            }
        }
        if let Some(ref scatter) = self.search_scatter.read().await.clone() {
            scatter.unregister_peer(node_id).await;
        }
        if let Some(ref bridge) = self.bridge.read().await.clone() {
            bridge.unregister_peer(node_id).await;
        }

        let stale_cas: Vec<PendingCas> = {
            let mut pending = self.pending_cas.lock().unwrap_or_else(|e| e.into_inner());
            let mut taken = Vec::new();
            let ids: Vec<String> = pending
                .iter()
                .filter(|(_, c)| c.node_id == node_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(c) = pending.remove(&id) {
                    taken.push(c);
                }
            }
            taken
        };
        for entry in stale_cas {
            entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .purge();
            let _ = entry.tx.send(Err(CasTransferError::Aborted(format!(
                "mesh connection to peer '{node_id}' dropped during CAS transfer"
            ))));
        }
    }

    async fn route_frame(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        match frame.frame_type {
            MeshFrameType::Ping => {
                self.send_frame(node_id, MeshFrame::pong(frame.stream_id));
            }
            MeshFrameType::EventBroadcast
            | MeshFrameType::SubscriptionFilter
            | MeshFrameType::EventSyncRequest
            | MeshFrameType::EventSyncResponse => {
                if frame.stream_id == EVENT_BUS_STREAM_ID {
                    if let Some(ref bridge) = self.bridge.read().await.clone() {
                        let _ = bridge.handle_inbound_frame(node_id, session, frame).await;
                    }
                }
            }
            MeshFrameType::AbortSignal => {
                if frame.stream_id == ABORT_SIGNAL_STREAM_ID {
                    self.handle_abort_frame(node_id, session, frame).await;
                }
            }
            MeshFrameType::MetaToolRpc if frame.stream_id == META_TOOL_STREAM_ID => {
                self.handle_meta_tool_frame(node_id, session, frame).await;
            }
            MeshFrameType::MailboxEnvelope if frame.stream_id == AGENT_MAILBOX_STREAM_ID => {
                // Concurrency cap (issue #448): refuse with a retryable
                // overflow ack instead of spawning an unbounded handler.
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_mailbox(node_id, session, frame);
                    return;
                };
                let n = node_id.to_string();
                let s = session.clone();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_mailbox_envelope(&n, &s, frame).await;
                });
            }
            MeshFrameType::MailboxAck if frame.stream_id == AGENT_MAILBOX_STREAM_ID => {
                self.handle_mailbox_ack(node_id, session, frame).await;
            }
            MeshFrameType::FederatedSearchRequest
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                // Concurrency cap (issue #448): answer with an empty response
                // instead of spawning a cross-project scan per frame.
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_search(node_id, session, frame);
                    return;
                };
                let n = node_id.to_string();
                let s = session.clone();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_search_request(&n, &s, frame).await;
                });
            }
            MeshFrameType::FederatedSearchResponse
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                self.resolve_search_response(node_id, session, frame);
            }
            MeshFrameType::CasFetchRequest if frame.stream_id == CAS_STREAM_ID => {
                // Concurrency cap (issue #448): refuse with a negative ack
                // instead of spawning an unbounded handler.
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_cas_fetch(node_id, session, frame);
                    return;
                };
                let n = node_id.to_string();
                let s = session.clone();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_cas_fetch(&n, &s, frame).await;
                });
            }
            MeshFrameType::CasChunk if frame.stream_id == CAS_STREAM_ID => {
                self.handle_cas_chunk(node_id, session, frame).await;
            }
            MeshFrameType::CasAck if frame.stream_id == CAS_STREAM_ID => {
                self.resolve_cas_ack(node_id, session, frame).await;
            }
            _ => {}
        }
    }

    fn decrypt_and_parse<T: serde::de::DeserializeOwned>(
        session: &NoiseSession,
        payload: &[u8],
        node_id: &str,
        stream_label: &str,
    ) -> Option<T> {
        let plaintext = match session.decrypt(payload) {
            Ok(pt) => pt,
            Err(e) => {
                eprintln!("[mesh-router] {stream_label} decrypt failed from peer '{node_id}': {e}");
                return None;
            }
        };
        match serde_json::from_slice::<T>(&plaintext) {
            Ok(val) => Some(val),
            Err(e) => {
                eprintln!("[mesh-router] {stream_label} parse failed from peer '{node_id}': {e}");
                None
            }
        }
    }

    /// Inbound Stream 0x07 abort (issue #448): the authenticated requesting
    /// peer must OWN the execution (it registered it) or outrank the owner's
    /// tier; the signal's claimed `originating_node_urn` is corroborated
    /// against the registry when it maps to a pinned peer, and refusals are
    /// journalled at warn.
    async fn handle_abort_frame(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(signal) = Self::decrypt_and_parse::<DistributedAbortSignal>(
            session,
            &frame.payload,
            node_id,
            "abort",
        ) else {
            return;
        };
        let requester = self.registry.read().await.get_peer(node_id).cloned();
        let Some(peer) = requester else {
            eprintln!(
                "[mesh-router] [warn] abort for execution '{}' from unpinned peer '{node_id}' refused (fail-closed)",
                signal.execution_id
            );
            return;
        };
        // Spoof-corroboration: when the claimed originating URN resolves to a
        // pinned peer, it must be the authenticated requester itself.
        if let Some(claimed_id) = self
            .registry
            .read()
            .await
            .find_peer_id(&signal.originating_node_urn)
        {
            if claimed_id != node_id {
                eprintln!(
                    "[mesh-router] [warn] abort for execution '{}' from peer '{node_id}' claims originating URN '{}' owned by '{claimed_id}' — refused (spoof guard)",
                    signal.execution_id, signal.originating_node_urn
                );
                return;
            }
        }
        match self
            .abort
            .trigger_abort(&signal.execution_id, node_id, peer.trust_tier)
            .await
        {
            super::abort::AbortOutcome::Delivered => {
                eprintln!(
                    "[mesh-router] Abort propagated from peer '{node_id}' for execution '{}'",
                    signal.execution_id
                );
            }
            super::abort::AbortOutcome::Refused { reason } => {
                eprintln!(
                    "[mesh-router] [warn] abort for execution '{}' from peer '{node_id}' refused: {reason}",
                    signal.execution_id
                );
            }
            super::abort::AbortOutcome::UnknownExecution => {}
        }
    }

    /// Negative acks for inbound frames refused at the concurrency cap
    /// (issue #448). Each stream gets the refusal its peer can act on: the
    /// mailbox ack reuses the retryable overflow reason, CAS fetch answers
    /// with a refused transfer, federated search answers empty.
    fn refuse_saturated_mailbox(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] mailbox envelope from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(envelope) = Self::decrypt_and_parse::<MailboxEnvelope>(
            session,
            &frame.payload,
            node_id,
            "MailboxEnvelope",
        ) {
            let ack = MailboxAck {
                message_id: envelope.message_id,
                accepted: false,
                reason: Some(super::mailbox::MAILBOX_INBOX_OVERFLOW_REASON.to_string()),
            };
            if let Ok(bytes) = serde_json::to_vec(&ack) {
                self.send_frame_encrypted(
                    node_id,
                    AGENT_MAILBOX_STREAM_ID,
                    MeshFrameType::MailboxAck,
                    &bytes,
                );
            }
        }
    }

    fn refuse_saturated_search(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] federated search from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(request) = Self::decrypt_and_parse::<FederatedSearchRequest>(
            session,
            &frame.payload,
            node_id,
            "FederatedSearchRequest",
        ) {
            let response = FederatedSearchResponse {
                request_id: request.request_id,
                peer_node_id: self.identity.node_id.clone(),
                peer_alias: String::new(),
                results: Vec::new(),
                execution_ms: 0,
            };
            if let Ok(bytes) = serde_json::to_vec(&response) {
                self.send_frame_encrypted(
                    node_id,
                    FEDERATED_SEARCH_STREAM_ID,
                    MeshFrameType::FederatedSearchResponse,
                    &bytes,
                );
            }
        }
    }

    fn refuse_saturated_cas_fetch(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] CAS fetch from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(req) = Self::decrypt_and_parse::<FetchArtifactRequest>(
            session,
            &frame.payload,
            node_id,
            "FetchArtifactRequest",
        ) {
            let ack = CasAck {
                transfer_id: req.transfer_id,
                urn: req.urn,
                ok: false,
                sha256: String::new(),
                reason: Some("node busy: inbound handler cap saturated; retry".to_string()),
            };
            if let Ok(bytes) = serde_json::to_vec(&ack) {
                self.send_frame_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasAck, &bytes);
            }
        }
    }

    /// Fire-and-forget encrypted send used by the refusal helpers (no error
    /// surface: the peer simply times out and retries if the link is dead).
    fn send_frame_encrypted(
        &self,
        node_id: &str,
        stream_id: u16,
        frame_type: MeshFrameType,
        plaintext: &[u8],
    ) {
        let cipher = {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            match conns.get(node_id) {
                Some(conn) => match conn.session.encrypt(plaintext) {
                    Ok(c) => c,
                    Err(_) => return,
                },
                None => return,
            }
        };
        self.send_frame(node_id, MeshFrame::new(stream_id, frame_type, cipher));
    }

    /// Serves an inbound Stream 0x04 envelope: peers absent from the pinned
    /// registry are dropped (no open relay), then the mailbox runs the
    /// addressed-to-self, TTL, size, session-identity binding, pinned-tier,
    /// and attestation gates and answers with an ack so the at-least-once
    /// sender can retire its entry. A delivered envelope drains into a wake
    /// session on this node.
    async fn handle_mailbox_envelope(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(mailbox) = self.mailbox.read().await.clone() else {
            return;
        };
        let Some(envelope) = Self::decrypt_and_parse::<MailboxEnvelope>(
            session,
            &frame.payload,
            node_id,
            "MailboxEnvelope",
        ) else {
            return;
        };
        let Some(peer) = self.registry.read().await.get_peer(node_id).cloned() else {
            return;
        };
        let ack = mailbox.accept_inbound(&peer, &envelope).await;
        let Ok(bytes) = serde_json::to_vec(&ack) else {
            return;
        };
        let _ = self
            .send_encrypted(
                node_id,
                AGENT_MAILBOX_STREAM_ID,
                MeshFrameType::MailboxAck,
                &bytes,
            )
            .await;
    }

    /// Retires a queued envelope on delivery ack (accepted or rejected).
    async fn handle_mailbox_ack(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(mailbox) = self.mailbox.read().await.clone() else {
            return;
        };
        let Some(ack) =
            Self::decrypt_and_parse::<MailboxAck>(session, &frame.payload, node_id, "MailboxAck")
        else {
            return;
        };
        mailbox.handle_ack(node_id, &ack).await;
    }

    /// Serves an inbound federated search query: fails closed for peers
    /// absent from the pinned registry, enforces the search tier floor
    /// (issue #448: observers are refused), refuses an unauthorized explicit
    /// project filter BEFORE the local scan runs, clamps the requested
    /// result count server-side, and answers with tenant-filtered,
    /// secret-scrubbed results.
    async fn handle_search_request(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(local_search) = self.search_local.read().await.clone() else {
            return;
        };
        let Some(handler) = self.search_handler.read().await.clone() else {
            return;
        };
        let Some(request) = Self::decrypt_and_parse::<FederatedSearchRequest>(
            session,
            &frame.payload,
            node_id,
            "FederatedSearchRequest",
        ) else {
            return;
        };
        let peer = self.registry.read().await.get_peer(node_id).cloned();
        let Some(peer) = peer else {
            eprintln!(
                "[mesh-router] Dropping federated search from unpinned peer '{node_id}' (tenant boundary, fail-closed)"
            );
            return;
        };

        if let Err(msg) = self.gate_inbound_search(node_id, &peer, &request) {
            eprintln!("[mesh-router] [warn] {msg}");
            self.send_empty_search_response(node_id, &request).await;
            return;
        }

        // Server-side clamp on the requested result count (issue #448).
        let mut request = request;
        request.top_k = request.top_k.min(super::search::MAX_FEDERATED_SEARCH_TOP_K);

        let raw_results = local_search(request.clone()).await;
        let response = handler.answer_request(&request, &peer, raw_results);
        if let Ok(bytes) = serde_json::to_vec(&response) {
            let _ = self
                .send_encrypted(
                    node_id,
                    FEDERATED_SEARCH_STREAM_ID,
                    MeshFrameType::FederatedSearchResponse,
                    &bytes,
                )
                .await;
        }
    }

    /// Structural gate for every inbound federated search (issue #448):
    /// 1. The caller must be a pinned peer whose trust tier reaches
    ///    [`MIN_INBOUND_SEARCH_TIER`] — observers get no cross-project scan.
    /// 2. An explicit `project_filter` the peer is not allowed is refused
    ///    BEFORE the local scan runs (the per-item filter in
    ///    `FederatedSearchHandler::answer_request` stays as defense in
    ///    depth, but a full cross-project read must not be paid for by a
    ///    request that could never see the results).
    fn gate_inbound_search(
        &self,
        caller_node_id: &str,
        peer: &MeshPeer,
        request: &FederatedSearchRequest,
    ) -> Result<(), String> {
        if peer.trust_tier.rank() < MIN_INBOUND_SEARCH_TIER.rank() {
            return Err(format!(
                "federated search from peer '{caller_node_id}' refused: tier '{}' is below the {MIN_INBOUND_SEARCH_TIER} search minimum",
                peer.trust_tier
            ));
        }
        if let Some(ref proj) = request.project_filter {
            if !peer.allows_project(proj) {
                return Err(format!(
                    "federated search from peer '{caller_node_id}' for unauthorized project '{proj}' refused (tenant boundary, fail-closed)"
                ));
            }
        }
        Ok(())
    }

    /// Answers a refused search with an empty result set echoing the request
    /// id, so the scatter leg resolves immediately instead of timing out.
    async fn send_empty_search_response(&self, node_id: &str, request: &FederatedSearchRequest) {
        let response = FederatedSearchResponse {
            request_id: request.request_id.clone(),
            peer_node_id: self.identity.node_id.clone(),
            peer_alias: String::new(),
            results: Vec::new(),
            execution_ms: 0,
        };
        if let Ok(bytes) = serde_json::to_vec(&response) {
            let _ = self
                .send_encrypted(
                    node_id,
                    FEDERATED_SEARCH_STREAM_ID,
                    MeshFrameType::FederatedSearchResponse,
                    &bytes,
                )
                .await;
        }
    }

    /// Resolves a pending outbound scatter query with an inbound peer
    /// response, correlating by `request_id` (falling back to the node's
    /// oldest pending query for legacy frames without one).
    fn resolve_search_response(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(resp) = Self::decrypt_and_parse::<FederatedSearchResponse>(
            session,
            &frame.payload,
            node_id,
            "FederatedSearchResponse",
        ) else {
            return;
        };
        let mut pending = self
            .pending_searches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let resolved = if resp.request_id.is_empty() {
            let key = pending
                .iter()
                .find(|(_, s)| s.node_id == node_id)
                .map(|(k, _)| k.clone());
            key.and_then(|k| pending.remove(&k))
        } else {
            match pending.get(&resp.request_id) {
                Some(s) if s.node_id == node_id => pending.remove(&resp.request_id),
                _ => None,
            }
        };
        if let Some(p) = resolved {
            let _ = p.tx.send(resp);
        }
    }

    // --- CAS deliverable transfer (Stream 0x06) -------------------------------

    /// Serves an inbound `CasFetchRequest`: fails closed for unpinned peers,
    /// refuses unauthorized projects, then corroborates the request URN's
    /// project against the blob's recorded attribution (issue #447 — the
    /// digest alone never authorizes a serve) and STREAMS verified chunks
    /// from disk in bounded 44-KiB reads (issue #448 — the blob is never
    /// materialized whole into memory). Each failure path answers with a
    /// `CasAck { ok: false }` so the receiver resolves its pending transfer
    /// instead of hanging.
    async fn handle_cas_fetch(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let serve = self.cas_serve.read().await.clone();
        let Some(serve) = serve else {
            return;
        };
        let max_bytes = *self.cas_max_bytes.read().await;
        let Some(req) = Self::decrypt_and_parse::<FetchArtifactRequest>(
            session,
            &frame.payload,
            node_id,
            "FetchArtifactRequest",
        ) else {
            return;
        };
        let peer = self.registry.read().await.get_peer(node_id).cloned();
        let Some(peer) = peer else {
            eprintln!(
                "[mesh-router] Dropping CAS fetch from unpinned peer '{node_id}' (tenant boundary, fail-closed)"
            );
            self.send_cas_ack(node_id, &req, false, Some("unpinned peer".to_string()))
                .await;
            return;
        };

        if !peer_allows_urn(&peer, &req.urn) {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!("unauthorized project for '{}'", req.urn)),
            )
            .await;
            return;
        }

        // Tenant binding on BOTH identifiers (issue #447): the blob must be
        // attributed to the request URN's project. Only a peer whose
        // allowlist covers every project may serve unattributed (legacy)
        // blobs.
        let allow_unattributed = peer_allows_all_projects(&peer);
        let Some(blob_path) = serve
            .resolve(&req.urn, &req.expected_sha256, allow_unattributed)
            .await
        else {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!(
                    "artifact '{}' not found or not attributed to this project",
                    req.urn
                )),
            )
            .await;
            return;
        };

        let mut blob = match tokio::fs::File::open(&blob_path).await {
            Ok(f) => f,
            Err(e) => {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some(format!("artifact read failed: {e}")),
                )
                .await;
                return;
            }
        };
        let total = match blob.metadata().await {
            Ok(m) => m.len(),
            Err(e) => {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some(format!("artifact stat failed: {e}")),
                )
                .await;
                return;
            }
        };

        if total > max_bytes as u64 {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!("artifact exceeds {} byte cap", max_bytes)),
            )
            .await;
            return;
        }

        let mut offset = req.start_offset.min(total);
        if offset > 0 && blob.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
            self.send_cas_ack(node_id, &req, false, Some("resume seek failed".to_string()))
                .await;
            return;
        }
        let mut buf = vec![0u8; CAS_CHUNK_SIZE];
        loop {
            let n = match blob.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    self.send_cas_ack(
                        node_id,
                        &req,
                        false,
                        Some(format!("artifact stream failed: {e}")),
                    )
                    .await;
                    return;
                }
            };
            let is_last = n == 0 || offset + n as u64 >= total;
            let frame_payload = ArtifactChunkFrame {
                transfer_id: req.transfer_id.clone(),
                urn: req.urn.clone(),
                offset,
                is_last,
                data_base64: if n == 0 {
                    String::new()
                } else {
                    encode_chunk(&buf[..n])
                },
            };
            let Ok(serialized) = serde_json::to_vec(&frame_payload) else {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some("chunk serialization failed".to_string()),
                )
                .await;
                return;
            };
            if self
                .send_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasChunk, &serialized)
                .await
                .is_err()
            {
                return;
            }
            offset += n as u64;
            if is_last {
                break;
            }
        }
    }

    /// Reassembles an inbound `CasChunk` for a pending transfer: writes the chunk
    /// at its offset, enforces the size cap, and on the final chunk verifies the
    /// rolling SHA-256, promotes the staging file into the cache on success, or
    /// purges it on mismatch.
    async fn handle_cas_chunk(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(chunk) = Self::decrypt_and_parse::<ArtifactChunkFrame>(
            session,
            &frame.payload,
            node_id,
            "ArtifactChunkFrame",
        ) else {
            return;
        };

        let (staging, store, expected_sha) = {
            let pending = self.pending_cas.lock().unwrap_or_else(|e| e.into_inner());
            let entry = match pending.get(&chunk.transfer_id) {
                Some(e) if e.node_id == node_id => e,
                _ => return,
            };
            let expected = entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .expected_sha256()
                .to_string();
            (entry.staging.clone(), entry.store.clone(), expected)
        };

        let data = match decode_chunk(&chunk.data_base64) {
            Ok(d) => d,
            Err(_) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal("invalid chunk encoding".to_string()),
                )
                .await;
                return;
            }
        };

        let received = staging.lock().unwrap_or_else(|e| e.into_inner()).received();
        let max_bytes = *self.cas_max_bytes.read().await;
        if received + data.len() as u64 > max_bytes as u64 {
            self.fail_pending(
                &chunk.transfer_id,
                node_id,
                CasTransferError::Oversize {
                    size: received + data.len() as u64,
                    cap: max_bytes,
                },
            )
            .await;
            return;
        }

        let outcome = {
            let staging = staging.clone();
            let offset = chunk.offset;
            let is_last = chunk.is_last;
            tokio::task::spawn_blocking(move || {
                staging
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .write_chunk(offset, &data, is_last)
            })
            .await
        };
        let outcome = match outcome {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal(e.to_string()),
                )
                .await;
                return;
            }
            Err(e) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal(e.to_string()),
                )
                .await;
                return;
            }
        };

        match outcome {
            ChunkOutcome::More => {}
            ChunkOutcome::Complete { digest } => {
                let taken = self
                    .pending_cas
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&chunk.transfer_id);
                if let Some(entry) = taken {
                    let committed = staging
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .commit(&store);
                    match committed {
                        Ok(path) => {
                            // Serve-time tenant attribution (issue #447): the
                            // received blob is provisioned under the fetch
                            // URN's project namespace. A malformed URN leaves
                            // the blob unattributed — it then fails closed
                            // for scoped peers at serve time.
                            if let Some(project) = extract_project_from_urn(&chunk.urn) {
                                store.attribute(&digest, &project).await;
                            } else {
                                eprintln!(
                                    "[mesh-router] [warn] committed CAS blob '{digest}' with malformed URN '{}' — left unattributed (fail-closed)",
                                    chunk.urn
                                );
                            }
                            let _ = entry.tx.send(Ok(path));
                            self.send_cas_ack_to(node_id, &chunk, true, Some(digest), None)
                                .await;
                        }
                        Err(e) => {
                            staging.lock().unwrap_or_else(|e| e.into_inner()).purge();
                            let _ = entry
                                .tx
                                .send(Err(CasTransferError::Internal(e.to_string())));
                            self.send_cas_ack_to(
                                node_id,
                                &chunk,
                                false,
                                None,
                                Some("promotion failed".to_string()),
                            )
                            .await;
                        }
                    }
                }
            }
            ChunkOutcome::ChecksumMismatch { digest } => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::ChecksumMismatch {
                        expected: expected_sha,
                        actual: digest,
                    },
                )
                .await;
            }
        }
    }

    /// Removes a pending CAS transfer, purges its staging file, and resolves the
    /// awaiting caller with `err`.
    async fn fail_pending(&self, transfer_id: &str, _node_id: &str, err: CasTransferError) {
        let taken = self
            .pending_cas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(transfer_id);
        if let Some(entry) = taken {
            entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .purge();
            let _ = entry.tx.send(Err(err));
        }
    }

    /// Receiver-side handler for the sender's final `CasAck` (refusal path):
    /// resolves a pending transfer that the serving node rejected. Acks are
    /// only honored for transfers owned by the sending peer.
    async fn resolve_cas_ack(&self, node_id: &str, session: &Arc<NoiseSession>, frame: MeshFrame) {
        let Some(ack) =
            Self::decrypt_and_parse::<CasAck>(session, &frame.payload, node_id, "CasAck")
        else {
            return;
        };
        if ack.ok {
            return; // success is resolved by the final chunk handler
        }
        let reason = ack.reason.clone().unwrap_or_else(|| "rejected".to_string());
        let err = if reason.contains("unauthorized") || reason.contains("project") {
            CasTransferError::Unauthorized(reason)
        } else if reason.contains("not found") {
            CasTransferError::NotFound(ack.urn.clone())
        } else if reason.contains("cap") || reason.contains("exceeds") {
            CasTransferError::Oversize {
                size: 0,
                cap: *self.cas_max_bytes.read().await,
            }
        } else {
            CasTransferError::Internal(reason)
        };
        let taken = {
            let mut pending = self.pending_cas.lock().unwrap_or_else(|e| e.into_inner());
            match pending.get(&ack.transfer_id) {
                Some(entry) if entry.node_id == node_id => pending.remove(&ack.transfer_id),
                _ => None,
            }
        };
        if let Some(entry) = taken {
            entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .purge();
            let _ = entry.tx.send(Err(err));
        }
    }

    /// Sends a `CasAck` from the serving node back to the requesting receiver.
    async fn send_cas_ack(
        &self,
        node_id: &str,
        req: &FetchArtifactRequest,
        ok: bool,
        reason: Option<String>,
    ) {
        let ack = CasAck {
            transfer_id: req.transfer_id.clone(),
            urn: req.urn.clone(),
            ok,
            sha256: String::new(),
            reason,
        };
        let Ok(serialized) = serde_json::to_vec(&ack) else {
            return;
        };
        let _ = self
            .send_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasAck, &serialized)
            .await;
    }

    /// Sends a `CasAck` from the receiver back to the serving node after
    /// verification completes.
    async fn send_cas_ack_to(
        &self,
        node_id: &str,
        chunk: &ArtifactChunkFrame,
        ok: bool,
        sha256: Option<String>,
        reason: Option<String>,
    ) {
        let ack = CasAck {
            transfer_id: chunk.transfer_id.clone(),
            urn: chunk.urn.clone(),
            ok,
            sha256: sha256.unwrap_or_default(),
            reason,
        };
        let Ok(serialized) = serde_json::to_vec(&ack) else {
            return;
        };
        let _ = self
            .send_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasAck, &serialized)
            .await;
    }

    /// Initiates a hash-verified artifact fetch from a peer over Stream 0x06.
    ///
    /// Resolves to the verified cache path on success, or a [`CasTransferError`]
    /// on refusal, corruption, oversize, or disconnection. Already-cached
    /// artifacts short-circuit without touching the network.
    pub async fn fetch_artifact(
        self: &Arc<Self>,
        peer_urn: &str,
        urn: &str,
        expected_sha256: &str,
        store: Arc<CasStore>,
    ) -> std::io::Result<PathBuf> {
        self.fetch_artifact_with(peer_urn, urn, expected_sha256, store, 0, None)
            .await
    }

    /// Like [`fetch_artifact`](Self::fetch_artifact) but resumes an interrupted
    /// transfer: `start_offset` tells the sender where to begin streaming, and
    /// `partial` (an existing staging file holding the first `start_offset`
    /// bytes) is continued rather than replaced.
    pub async fn fetch_artifact_resume(
        self: &Arc<Self>,
        peer_urn: &str,
        urn: &str,
        expected_sha256: &str,
        store: Arc<CasStore>,
        start_offset: u64,
        partial: &std::path::Path,
    ) -> std::io::Result<PathBuf> {
        self.fetch_artifact_with(
            peer_urn,
            urn,
            expected_sha256,
            store,
            start_offset,
            Some(partial.to_path_buf()),
        )
        .await
    }

    async fn fetch_artifact_with(
        self: &Arc<Self>,
        peer_urn: &str,
        urn: &str,
        expected_sha256: &str,
        store: Arc<CasStore>,
        start_offset: u64,
        partial: Option<std::path::PathBuf>,
    ) -> std::io::Result<PathBuf> {
        if store.contains(expected_sha256) {
            return Ok(store.cache_path(expected_sha256));
        }
        let node_id = self
            .ensure_connection(peer_urn)
            .await
            .map_err(|e| std::io::Error::other(format!("CAS dial to '{peer_urn}' failed: {e}")))?;

        let staging = {
            let store_for_staging = store.clone();
            let expected = expected_sha256.to_string();
            let opened = tokio::task::spawn_blocking(move || match partial {
                Some(p) => CasStagingReceiver::resume(&expected, &p),
                None => CasStagingReceiver::new(&store_for_staging, &expected),
            })
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
            match opened {
                Ok(s) => Arc::new(Mutex::new(s)),
                Err(e) => return Err(std::io::Error::other(e.to_string())),
            }
        };
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let (otx, orx) = oneshot::channel();
        {
            // Per-peer bound on the pending-transfer map (issue #448): a
            // caller may not accumulate unbounded half-open transfers
            // against one peer.
            let mut pending = self.pending_cas.lock().unwrap_or_else(|e| e.into_inner());
            if pending.values().filter(|c| c.node_id == node_id).count() >= MAX_PENDING_CAS_PER_PEER
            {
                return Err(std::io::Error::other(format!(
                    "too many pending CAS transfers to peer '{node_id}' (cap {})",
                    MAX_PENDING_CAS_PER_PEER
                )));
            }
            pending.insert(
                transfer_id.clone(),
                PendingCas {
                    tx: otx,
                    node_id: node_id.clone(),
                    store: store.clone(),
                    staging: staging.clone(),
                },
            );
        }

        let req = FetchArtifactRequest {
            transfer_id: transfer_id.clone(),
            urn: urn.to_string(),
            expected_sha256: expected_sha256.to_string(),
            start_offset,
        };
        let bytes = serde_json::to_vec(&req).map_err(|e| std::io::Error::other(e.to_string()))?;
        if let Err(e) = self
            .send_encrypted(
                node_id.as_str(),
                CAS_STREAM_ID,
                MeshFrameType::CasFetchRequest,
                &bytes,
            )
            .await
        {
            self.pending_cas
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&transfer_id);
            return Err(std::io::Error::other(e.to_string()));
        }

        match tokio::time::timeout(std::time::Duration::from_secs(120), orx).await {
            Ok(Ok(Ok(path))) => Ok(path),
            Ok(Ok(Err(e))) => Err(std::io::Error::other(e.to_string())),
            Ok(Err(_)) => Err(std::io::Error::other("CAS transfer cancelled locally")),
            Err(_) => {
                self.pending_cas
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&transfer_id);
                Err(std::io::Error::other("CAS transfer timed out"))
            }
        }
    }

    /// Sends one correlated federated search request over Stream 0x08 and
    /// awaits the peer's response. The pending slot self-cleans when the
    /// future is dropped (scatter timeout) or the peer disconnects.
    pub async fn dispatch_search(
        self: &Arc<Self>,
        node_urn: &str,
        request: &FederatedSearchRequest,
    ) -> io::Result<FederatedSearchResponse> {
        let node_id = match self.registry.read().await.find_peer_id(node_urn) {
            Some(id) => id,
            None => node_urn.to_string(),
        };

        let (otx, orx) = oneshot::channel();
        self.pending_searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                request.request_id.clone(),
                PendingSearch {
                    tx: otx,
                    node_id: node_id.clone(),
                },
            );
        let mut guard = PendingSearchGuard {
            pending: Arc::clone(&self.pending_searches),
            request_id: request.request_id.clone(),
            armed: true,
        };

        let bytes = serde_json::to_vec(request)
            .map_err(|e| io::Error::other(format!("federated search serialization failed: {e}")))?;
        if let Err(e) = self
            .send_encrypted(
                &node_id,
                FEDERATED_SEARCH_STREAM_ID,
                MeshFrameType::FederatedSearchRequest,
                &bytes,
            )
            .await
        {
            return Err(io::Error::other(e.to_string()));
        }

        match orx.await {
            Ok(resp) => {
                guard.armed = false;
                Ok(resp)
            }
            Err(_) => Err(io::Error::other(format!(
                "mesh search '{}' to node '{node_id}' was cancelled locally",
                request.request_id
            ))),
        }
    }

    async fn handle_meta_tool_frame(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let plaintext = match session.decrypt(&frame.payload) {
            Ok(pt) => pt,
            Err(e) => {
                eprintln!("[mesh-router] inbound frame decrypt failed from peer '{node_id}': {e}");
                return;
            }
        };

        // 1. Response for one of our pending outbound calls?
        if let Ok(resp) = serde_json::from_slice::<MetaToolRpcResponse>(&plaintext) {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(p) = pending.get(&resp.call_id) {
                if p.node_id == node_id {
                    let p = pending.remove(&resp.call_id).expect("checked above");
                    drop(pending);
                    let _ = p.tx.send(Ok(resp));
                    return;
                }
            }
            return; // unsolicited response: drop
        }

        // 2. Inbound execution request for the local worker.
        let request = match serde_json::from_slice::<MetaToolRpcRequest>(&plaintext) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[mesh-router] inbound MetaToolRpcRequest parse failed from peer '{node_id}': {e}");
                return;
            }
        };
        let r_self = self.clone();
        let exec_node = node_id.to_string();
        tokio::spawn(async move {
            r_self.execute_inbound_request(&exec_node, request).await;
        });
    }

    async fn execute_inbound_request(self: Arc<Self>, node_id: &str, request: MetaToolRpcRequest) {
        let worker = self.worker.read().await.clone();
        let Some(worker) = worker else {
            self.emit_inbound_execution_audit(node_id, &request, "refused", "no worker sandbox");
            let _ = self
                .send_attested_error(
                    node_id,
                    &request.call_id,
                    "node does not accept remote tool execution (no worker sandbox configured)",
                )
                .await;
            return;
        };

        // Structural gate stack, applied to EVERY inbound execution request
        // (issue #412): trust tier first, then the tenant boundary. Neither
        // gate keys on the tool name.
        if let Err(msg) = self.gate_inbound_execution(node_id, &request).await {
            self.emit_inbound_execution_audit(node_id, &request, "refused", &msg);
            let _ = self
                .send_attested_error(node_id, &request.call_id, &msg)
                .await;
            return;
        }

        // Ownership registration (issue #448): the authenticated caller peer
        // owns this execution — an inbound abort must come from this peer or
        // one at or above its tier. The gate above already refused unpinned
        // peers, so the tier lookup cannot fail here; Default (Untrusted)
        // would only tighten the check.
        let owner_tier = self
            .registry
            .read()
            .await
            .get_peer(node_id)
            .map(|p| p.trust_tier)
            .unwrap_or_default();
        let abort_rx = self
            .abort
            .register(&request.call_id, node_id, owner_tier)
            .await;
        let ctx = ToolContext {
            cwd: self.sandbox_base.clone().unwrap_or_default(),
            abort_signal: Arc::new(abort_rx),
            locality: request.locality.clone(),
            caller_node_urn: Some(request.caller_node_urn.clone()),
            ..Default::default()
        };

        let outcome = worker.execute_request(request.clone(), &ctx).await;
        self.abort.unregister(&request.call_id).await;

        self.emit_inbound_execution_audit(
            node_id,
            &request,
            "granted",
            &match &outcome {
                Ok(resp) => {
                    if resp.result.is_error {
                        "executed: tool error".to_string()
                    } else {
                        "executed".to_string()
                    }
                }
                Err(e) => format!("execution failed: {e}"),
            },
        );

        let response = match outcome {
            Ok(resp) => resp,
            Err(e) => match worker.attested_error_response(&request.call_id, &e.to_string()) {
                Ok(resp) => resp,
                Err(_) => return,
            },
        };
        if let Ok(bytes) = serde_json::to_vec(&response) {
            let _ = self
                .send_encrypted(
                    node_id,
                    META_TOOL_STREAM_ID,
                    MeshFrameType::MetaToolRpc,
                    &bytes,
                )
                .await;
        }
    }

    /// One fleet-feed audit record per inbound meta-tool execution attempt
    /// (granted or refused), so remote-driven work is always traceable.
    fn emit_inbound_execution_audit(
        &self,
        node_id: &str,
        request: &MetaToolRpcRequest,
        outcome: &str,
        detail: &str,
    ) {
        emit_global(
            FeedEvent::new(EventKind::RemoteToolExecuted)
                .node(node_id)
                .correlation_id(request.call_id.clone())
                .extra("tool", serde_json::json!(request.tool_name))
                .extra("outcome", serde_json::json!(outcome))
                .extra("detail", serde_json::json!(detail)),
        );
    }

    /// Structural gate for every inbound execution (issue #412):
    /// 1. The caller must be a pinned peer whose trust tier reaches
    ///    [`MIN_INBOUND_EXECUTION_TIER`].
    /// 2. A request that declares a `project_slug` (any tool) must be tenant-
    ///    authorized for that project (`peer.allows_project`, fail-closed);
    ///    `subagent_task` additionally requires the slug to be present, since
    ///    its sandbox/publication contract is project-scoped.
    async fn gate_inbound_execution(
        &self,
        caller_node_id: &str,
        request: &MetaToolRpcRequest,
    ) -> Result<(), String> {
        let (tier, project_allowed) = {
            let reg = self.registry.read().await;
            let Some(peer) = reg.get_peer(caller_node_id) else {
                return Err(format!(
                    "peer '{caller_node_id}' is not pinned in the registry; refusing remote execution"
                ));
            };
            let project = request
                .input
                .get("project_slug")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if request.tool_name == "subagent_task" && project.is_empty() {
                return Err(
                    "subagent_task request is missing 'project_slug'; refusing remote execution"
                        .to_string(),
                );
            }
            let allowed = project.is_empty() || peer.allows_project(project);
            (peer.trust_tier, allowed)
        };
        if tier.rank() < MIN_INBOUND_EXECUTION_TIER.rank() {
            return Err(format!(
                "trust tier '{tier}' is below the '{}' minimum for remote tool execution (fail-closed)",
                MIN_INBOUND_EXECUTION_TIER
            ));
        }
        if !project_allowed {
            let project = request
                .input
                .get("project_slug")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            return Err(format!(
                "peer '{caller_node_id}' is not authorized for project '{project}' on this node (tenant boundary, fail-closed)"
            ));
        }
        Ok(())
    }

    async fn send_attested_error(
        &self,
        node_id: &str,
        call_id: &str,
        message: &str,
    ) -> Result<(), ToolError> {
        let result = ToolResult {
            data: serde_json::json!({ "error": message, "output": message }),
            is_error: true,
        };
        let payload =
            serde_json::to_vec(&result).map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        let attestation = ToolAttestationEnvelope::sign(call_id, &self.identity, &payload)
            .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        let response = MetaToolRpcResponse {
            call_id: call_id.to_string(),
            result,
            attestation,
        };
        let bytes =
            serde_json::to_vec(&response).map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        self.send_encrypted(
            node_id,
            META_TOOL_STREAM_ID,
            MeshFrameType::MetaToolRpc,
            &bytes,
        )
        .await
    }

    /// Resolves or dials the peer connection, then performs one correlated
    /// meta-tool RPC with a hard timeout.
    pub async fn call_tool(
        self: &Arc<Self>,
        target_node_urn: &str,
        request: MetaToolRpcRequest,
        timeout: Duration,
    ) -> Result<MetaToolRpcResponse, ToolError> {
        let node_id = self.ensure_connection(target_node_urn).await?;
        let (otx, orx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                request.call_id.clone(),
                PendingCall {
                    tx: otx,
                    node_id: node_id.clone(),
                },
            );

        let bytes =
            serde_json::to_vec(&request).map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        let send_res = self
            .send_encrypted(
                &node_id,
                META_TOOL_STREAM_ID,
                MeshFrameType::MetaToolRpc,
                &bytes,
            )
            .await;
        if let Err(e) = send_res {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request.call_id);
            return Err(e);
        }

        match tokio::time::timeout(timeout, orx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(ToolError::ExecutionFailed(format!(
                "mesh call '{}' to '{}' was cancelled locally",
                request.call_id, target_node_urn
            ))),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request.call_id);
                Err(ToolError::ExecutionFailed(format!(
                    "mesh call '{}' to node '{}' timed out after {}s",
                    request.call_id,
                    target_node_urn,
                    timeout.as_secs()
                )))
            }
        }
    }

    /// Forwards a caller-local cancellation to the executing peer over
    /// Stream 0x07 so the remote agent stops burning tokens.
    pub async fn send_abort(&self, target_node_urn: &str, call_id: &str, reason: &str) {
        let node_id = match self.registry.read().await.find_peer_id(target_node_urn) {
            Some(id) => id,
            None => return,
        };
        let signal = DistributedAbortSignal {
            execution_id: call_id.to_string(),
            session_id: None,
            reason: reason.to_string(),
            originating_node_urn: self.identity.node_urn.clone(),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };
        if let Ok(bytes) = serde_json::to_vec(&signal) {
            let _ = self
                .send_encrypted(
                    &node_id,
                    ABORT_SIGNAL_STREAM_ID,
                    MeshFrameType::AbortSignal,
                    &bytes,
                )
                .await;
        }
    }

    /// Returns the registry node id for a peer, dialing an outbound connection
    /// through the router's own multiplexer when none is attached yet.
    async fn ensure_connection(
        self: &Arc<Self>,
        target_node_urn: &str,
    ) -> Result<String, ToolError> {
        let node_id = self
            .registry
            .read()
            .await
            .find_peer_id(target_node_urn)
            .ok_or_else(|| {
                ToolError::ExecutionFailed(format!(
                    "no pinned mesh peer matches '{target_node_urn}'"
                ))
            })?;

        {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            if conns.contains_key(&node_id) {
                return Ok(node_id);
            }
        }

        // Serialize dials so concurrent first calls share one connection.
        let _guard = self.dial_lock.lock().await;
        {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            if conns.contains_key(&node_id) {
                return Ok(node_id);
            }
        }

        let endpoint = {
            let reg = self.registry.read().await;
            reg.get_peer(&node_id)
                .and_then(|p| p.endpoints.first().cloned())
        };
        let Some(endpoint) = endpoint else {
            return Err(ToolError::ExecutionFailed(format!(
                "peer '{node_id}' has no known endpoint; wait for discovery or pair the peer first"
            )));
        };

        let (outcome, stream) =
            MeshClient::connect_stream(&endpoint, &self.identity, self.registry.clone())
                .await
                .map_err(|e| {
                    ToolError::ExecutionFailed(format!("mesh dial to '{endpoint}' failed: {e}"))
                })?;
        let session = match outcome {
            HandshakeOutcome::Established(s) => Arc::new(s),
            HandshakeOutcome::Quarantined { .. } => {
                return Err(ToolError::ExecutionFailed(format!(
                    "mesh dial to '{endpoint}' landed in the Consent Gate quarantine; approve the peer first"
                )));
            }
        };
        let stream = stream.ok_or_else(|| {
            ToolError::ExecutionFailed("quarantined handshake returned no stream".to_string())
        })?;

        let (tx, rx) = mpsc::channel::<MeshFrame>(1024);
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                node_id.clone(),
                PeerConnection {
                    session: session.clone(),
                    tx,
                },
            );
        self.spawn_conn_tasks(&node_id, &session, rx, stream);

        // Mirror attach(): outbound dials join the federated scatter too, so
        // a node that reaches peers via discovery auto-connect searches over
        // them exactly like it would over passively accepted connections.
        if let Some(ref scatter) = self.search_scatter.read().await.clone() {
            scatter
                .register_peer(&node_id, Arc::new(MeshSearchDispatcher::new(self.clone())))
                .await;
        }

        // Mirror attach(): an outbound dial also flushes the mailbox backlog and
        // drains the inbox, so store-and-forward delivery is direction-agnostic.
        self.flush_mailbox_on_connect(&node_id).await;

        Ok(node_id)
    }

    fn send_frame(&self, node_id: &str, frame: MeshFrame) {
        if let Some(conn) = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(node_id)
        {
            let _ = conn.tx.try_send(frame);
        }
    }

    async fn send_encrypted(
        &self,
        node_id: &str,
        stream_id: u16,
        frame_type: MeshFrameType,
        plaintext: &[u8],
    ) -> Result<(), ToolError> {
        let cipher = {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            let conn = conns.get(node_id).ok_or_else(|| {
                ToolError::ExecutionFailed(format!("no active mesh connection to '{node_id}'"))
            })?;
            conn.session
                .encrypt(plaintext)
                .map_err(|e| ToolError::ExecutionFailed(format!("mesh encryption failed: {e}")))?
        };
        self.send_frame(node_id, MeshFrame::new(stream_id, frame_type, cipher));
        Ok(())
    }

    /// Shuts down all connection tasks.
    pub fn shutdown(&self) {
        self.shutdown_notify.notify_waiters();
    }
}

/// Production [`RemoteToolDispatcher`] backed by a shared router handle.
#[derive(Clone)]
pub struct MeshToolDispatcher {
    router: Arc<MeshStreamRouter>,
    timeout: Duration,
}

impl MeshToolDispatcher {
    /// Wraps a router with the default dispatch timeout.
    pub fn new(router: Arc<MeshStreamRouter>) -> Self {
        Self {
            router,
            timeout: Duration::from_secs(DEFAULT_META_TOOL_TIMEOUT_SECS),
        }
    }

    /// Overrides the per-call timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[async_trait::async_trait]
impl RemoteToolDispatcher for MeshToolDispatcher {
    async fn dispatch(
        &self,
        target_node_urn: &str,
        request: MetaToolRpcRequest,
    ) -> Result<MetaToolRpcResponse, ToolError> {
        self.router
            .call_tool(target_node_urn, request, self.timeout)
            .await
    }

    async fn cancel(&self, target_node_urn: &str, call_id: &str) {
        self.router
            .send_abort(target_node_urn, call_id, "caller aborted")
            .await;
    }

    /// 24E E2 CAS return leg: pulls a content-addressed deliverable from the
    /// peer over Stream 0x06, resolving to the hash-verified cache path.
    /// Requires the local CAS store slot to be bound; an unbound store
    /// (`None`) surfaces as `Some(Err)` so the caller logs a loud, actionable
    /// failure instead of silently keeping the remote reference.
    async fn fetch_artifact(
        &self,
        peer_urn: &str,
        urn: &str,
        sha256: &str,
    ) -> Option<std::io::Result<std::path::PathBuf>> {
        let store = self.router.cas_store.read().await.clone()?;
        Some(
            self.router
                .fetch_artifact(peer_urn, urn, sha256, store)
                .await,
        )
    }
}

/// Outbound federated-search leg of the router: implements
/// [`FederatedSearchDispatcher`] over Stream 0x08 so a
/// [`FederatedSearchScatter`] can reach every attached peer. Registered into
/// the scatter when a peer connection attaches; unregistered on disconnect.
#[derive(Clone)]
pub struct MeshSearchDispatcher {
    router: Arc<MeshStreamRouter>,
}

impl MeshSearchDispatcher {
    fn new(router: Arc<MeshStreamRouter>) -> Self {
        Self { router }
    }
}

#[async_trait::async_trait]
impl FederatedSearchDispatcher for MeshSearchDispatcher {
    async fn dispatch_search(
        &self,
        target_node_urn: &str,
        request: &FederatedSearchRequest,
    ) -> Result<FederatedSearchResponse, io::Error> {
        self.router.dispatch_search(target_node_urn, request).await
    }
}

/// Outbound agent-mailbox leg of the router: implements
/// [`MailboxWireDispatcher`] over Stream 0x04 so the mailbox can flush queued
/// envelopes and answer with acks. Installed when the mailbox leg is bound.
#[derive(Clone)]
pub struct MeshMailboxDispatcher {
    router: Arc<MeshStreamRouter>,
}

impl MeshMailboxDispatcher {
    fn new(router: Arc<MeshStreamRouter>) -> Self {
        Self { router }
    }
}

#[async_trait::async_trait]
impl MailboxWireDispatcher for MeshMailboxDispatcher {
    async fn send_envelope(
        &self,
        target_node_id: &str,
        envelope: &MailboxEnvelope,
    ) -> Result<(), MailboxError> {
        let bytes =
            serde_json::to_vec(envelope).map_err(|e| MailboxError::Serialization(e.to_string()))?;
        self.router
            .send_encrypted(
                target_node_id,
                AGENT_MAILBOX_STREAM_ID,
                MeshFrameType::MailboxEnvelope,
                &bytes,
            )
            .await
            .map_err(|e| MailboxError::Transport(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::framing::FEDERATED_SEARCH_STREAM_ID;
    use super::super::noise::establish_in_memory_session_pair;
    use super::super::peers::MeshPeer;
    use super::*;

    fn test_router(alias: &str) -> Arc<MeshStreamRouter> {
        let identity = NodeIdentity::generate(Some(alias.to_string()));
        let dir = std::env::temp_dir().join(format!("mesh-router-test-{}", uuid::Uuid::new_v4()));
        let registry = PeerRegistry::load_or_create(dir).expect("registry");
        MeshStreamRouter::new(identity, Arc::new(RwLock::new(registry)), None, None)
    }

    fn search_response(request_id: &str) -> FederatedSearchResponse {
        FederatedSearchResponse {
            request_id: request_id.to_string(),
            peer_node_id: "peer-node".to_string(),
            peer_alias: "peer".to_string(),
            results: Vec::new(),
            execution_ms: 1,
        }
    }

    #[tokio::test]
    async fn test_dispatch_without_connection_fails_and_cleans_pending() {
        let router = test_router("no-conn");
        let req = FederatedSearchRequest::new("q".to_string(), vec![], 5, None);
        let res = router
            .dispatch_search("urn:kervan:node:absent-peer", &req)
            .await;
        assert!(res.is_err(), "search without a live connection must fail");
        assert!(
            router
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "guard must purge the pending slot on failure"
        );
    }

    #[tokio::test]
    async fn test_search_response_correlates_by_request_id_and_node() {
        let router = test_router("corr");
        let node_id = NodeIdentity::generate(Some("remote".to_string()));
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, &node_id);
        let local_session = Arc::new(local_session);
        let remote_session = Arc::new(remote_session);

        let (tx, rx) = oneshot::channel();
        router
            .pending_searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "req-1".to_string(),
                PendingSearch {
                    tx,
                    node_id: "peer-1".to_string(),
                },
            );

        let encrypt_frame = |resp: &FederatedSearchResponse| {
            let payload = remote_session
                .encrypt(&serde_json::to_vec(resp).expect("serialize"))
                .expect("encrypt");
            MeshFrame::new(
                FEDERATED_SEARCH_STREAM_ID,
                MeshFrameType::FederatedSearchResponse,
                payload,
            )
        };

        // Unknown request_id: nothing resolves, slot stays armed.
        router.resolve_search_response(
            "peer-1",
            &local_session,
            encrypt_frame(&search_response("req-unknown")),
        );
        assert!(rx.is_empty(), "unmatched id must not resolve a slot");

        // Right id, wrong node: tenant check keeps the slot armed.
        router.resolve_search_response(
            "peer-imposter",
            &local_session,
            encrypt_frame(&search_response("req-1")),
        );
        assert!(rx.is_empty(), "mismatched node must not resolve a slot");
        assert_eq!(
            router
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            1
        );

        // Right id, right node: resolves and drains the slot.
        router.resolve_search_response(
            "peer-1",
            &local_session,
            encrypt_frame(&search_response("req-1")),
        );
        let resp = rx.await.expect("pending slot resolved");
        assert_eq!(resp.request_id, "req-1");
        assert!(router
            .pending_searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
    }

    #[tokio::test]
    async fn test_disconnect_fails_pending_searches_for_that_node() {
        let router = test_router("disconnect");
        let (tx_a, rx_a) = oneshot::channel();
        let (tx_b, mut rx_b) = oneshot::channel();
        {
            let mut pending = router
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.insert(
                "req-a".to_string(),
                PendingSearch {
                    tx: tx_a,
                    node_id: "gone".to_string(),
                },
            );
            pending.insert(
                "req-b".to_string(),
                PendingSearch {
                    tx: tx_b,
                    node_id: "still-here".to_string(),
                },
            );
        }

        router.clone().handle_disconnect("gone").await;

        let resp = rx_a.await.expect("dropped peer resolves its pending slot");
        assert_eq!(resp.peer_node_id, "gone");
        assert!(resp.results.is_empty());
        // The surviving slot stays pending: its receiver still waits.
        assert!(matches!(
            rx_b.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(
            router
                .pending_searches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            1,
            "only the disconnected node's slots are purged"
        );
    }

    fn pinned_peer(id: &NodeIdentity, tier: TrustTier, projects: &[&str]) -> MeshPeer {
        MeshPeer {
            node_id: id.node_id.clone(),
            node_urn: id.node_urn.clone(),
            alias: id.alias.clone(),
            public_key_base64: id.public_key_base64.clone(),
            trust_tier: tier,
            endpoints: vec![],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: projects.iter().map(|p| (*p).to_string()).collect(),
            last_seen_seq: 0,
        }
    }

    fn meta_request(tool: &str, project_slug: Option<&str>) -> MetaToolRpcRequest {
        let mut input = serde_json::Map::new();
        if let Some(slug) = project_slug {
            input.insert("project_slug".to_string(), serde_json::json!(slug));
        }
        MetaToolRpcRequest {
            call_id: "call-gate".to_string(),
            tool_name: tool.to_string(),
            input: serde_json::Value::Object(input),
            caller_node_urn: "urn:kervan:node:caller".to_string(),
            locality: crate::tools::trait_def::ExecutionLocality::Local,
            timestamp: 1,
        }
    }

    async fn pin_peer(router: &MeshStreamRouter, peer: &MeshPeer) {
        router
            .registry
            .write()
            .await
            .pin_peer(peer.clone())
            .expect("pin peer");
    }

    /// Issue #412: inbound meta-tool execution is gated on trust tier — an
    /// Observer/Worker peer is refused where it previously drove the full
    /// agent toolbelt, and only Director+ passes.
    #[tokio::test]
    async fn test_inbound_execution_gate_requires_director_tier() {
        let router = test_router("tier-gate");
        let peer_id = NodeIdentity::generate(Some("worker-peer".to_string()));

        // Unpinned peers fail closed.
        let err = router
            .gate_inbound_execution(
                &peer_id.node_id,
                &meta_request("subagent_task", Some("proj")),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not pinned"), "{err}");

        pin_peer(
            &router,
            &pinned_peer(&peer_id, TrustTier::Worker, &["proj"]),
        )
        .await;
        let err = router
            .gate_inbound_execution(
                &peer_id.node_id,
                &meta_request("subagent_task", Some("proj")),
            )
            .await
            .unwrap_err();
        assert!(err.contains("below the"), "tier gate must refuse: {err}");

        let director = NodeIdentity::generate(Some("director-peer".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&director, TrustTier::Director, &["proj"]),
        )
        .await;
        assert!(
            router
                .gate_inbound_execution(&director.node_id, &meta_request("dummy_echo", None))
                .await
                .is_ok(),
            "director-tier peer passes the tier gate"
        );
    }

    /// Issue #412: the tenant boundary is structural — it applies to every
    /// inbound execution with a declared project, not only to a
    /// `tool_name == "subagent_task"` string compare, and `subagent_task`
    /// cannot skip it by omitting the slug.
    #[tokio::test]
    async fn test_inbound_execution_gate_is_structural_tenant_check() {
        let router = test_router("tenant-gate");
        let peer_id = NodeIdentity::generate(Some("scoped-peer".to_string()));
        // Empty allowed_projects (the new first-encounter default) fails closed.
        pin_peer(&router, &pinned_peer(&peer_id, TrustTier::Director, &[])).await;

        let err = router
            .gate_inbound_execution(
                &peer_id.node_id,
                &meta_request("subagent_task", Some("proj")),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not authorized"), "{err}");

        // The same refusal for a NON-subagent tool declaring a project.
        let err = router
            .gate_inbound_execution(&peer_id.node_id, &meta_request("other_tool", Some("proj")))
            .await
            .unwrap_err();
        assert!(
            err.contains("not authorized"),
            "tenant gate must apply to every tool: {err}"
        );

        // subagent_task without a slug is refused outright.
        let err = router
            .gate_inbound_execution(&peer_id.node_id, &meta_request("subagent_task", None))
            .await
            .unwrap_err();
        assert!(err.contains("missing 'project_slug'"), "{err}");

        // Scoped to an allowed project, the gate passes.
        let scoped = NodeIdentity::generate(Some("scoped-ok".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&scoped, TrustTier::Director, &["proj-x"]),
        )
        .await;
        assert!(router
            .gate_inbound_execution(
                &scoped.node_id,
                &meta_request("subagent_task", Some("proj-x"))
            )
            .await
            .is_ok());
        let err = router
            .gate_inbound_execution(
                &scoped.node_id,
                &meta_request("subagent_task", Some("proj-y")),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not authorized"), "{err}");
    }

    /// Issue #448: the inbound federated-search gate refuses unpinned peers
    /// and observers (below the Worker search minimum), and refuses an
    /// explicit project_filter the peer is not allowed — BEFORE any local
    /// scan would run.
    #[tokio::test]
    async fn test_inbound_search_gate_requires_worker_tier_and_allowed_project() {
        let router = test_router("search-gate");
        let observer_id = NodeIdentity::generate(Some("observer-peer".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&observer_id, TrustTier::Observer, &["proj"]),
        )
        .await;
        let worker_id = NodeIdentity::generate(Some("worker-search-peer".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&worker_id, TrustTier::Worker, &["proj-x"]),
        )
        .await;
        let observer = router
            .registry
            .read()
            .await
            .get_peer(&observer_id.node_id)
            .cloned()
            .unwrap();
        let worker = router
            .registry
            .read()
            .await
            .get_peer(&worker_id.node_id)
            .cloned()
            .unwrap();

        let observer_req = FederatedSearchRequest::new("q".to_string(), vec![], 5, None);
        let err = router
            .gate_inbound_search(&observer_id.node_id, &observer, &observer_req)
            .unwrap_err();
        assert!(err.contains("below the"), "observer must be refused: {err}");

        let scoped_req =
            FederatedSearchRequest::new("q".to_string(), vec![], 5, Some("proj-y".to_string()));
        let err = router
            .gate_inbound_search(&worker_id.node_id, &worker, &scoped_req)
            .unwrap_err();
        assert!(
            err.contains("unauthorized project"),
            "an explicit unauthorized project_filter must be refused pre-scan: {err}"
        );

        let allowed_req =
            FederatedSearchRequest::new("q".to_string(), vec![], 5, Some("proj-x".to_string()));
        assert!(router
            .gate_inbound_search(&worker_id.node_id, &worker, &allowed_req)
            .is_ok());
    }

    /// Issue #448: inbound frames beyond the inbound concurrency cap are
    /// refused, not executed — a saturated CAS fetch gets a negative ack
    /// carrying a busy reason instead of a handler spawn.
    #[tokio::test]
    async fn test_saturated_inbound_cas_fetch_gets_negative_ack() {
        let router = test_router("saturated-cas");
        let peer_id = NodeIdentity::generate(Some("cas-peer".to_string()));
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, &peer_id);
        let local_session = Arc::new(local_session);
        let remote_session = Arc::new(remote_session);

        router.set_inbound_concurrency(1).await;
        // Hold the single permit: the router is saturated.
        let permit = router.claim_inbound_permit().await;
        assert!(permit.is_some(), "one permit must be claimable at cap 1");
        assert!(!router.has_inbound_capacity().await);

        let (tx, mut rx) = mpsc::channel::<MeshFrame>(16);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer_id.node_id.clone(),
                PeerConnection {
                    session: local_session.clone(),
                    tx,
                },
            );

        let req = FetchArtifactRequest {
            transfer_id: "t-saturated".to_string(),
            urn: "urn:kervan:artifact:proj-x:file".to_string(),
            expected_sha256: "deadbeef".to_string(),
            start_offset: 0,
        };
        let cipher = remote_session
            .encrypt(&serde_json::to_vec(&req).expect("serialize"))
            .expect("encrypt");
        let frame = MeshFrame::new(CAS_STREAM_ID, MeshFrameType::CasFetchRequest, cipher);
        router
            .route_frame(&peer_id.node_id, &local_session, frame)
            .await;

        let ack_frame = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("negative ack must arrive")
            .expect("channel open");
        assert_eq!(ack_frame.frame_type, MeshFrameType::CasAck);
        let plaintext = remote_session.decrypt(&ack_frame.payload).expect("decrypt");
        let ack: CasAck = serde_json::from_slice(&plaintext).expect("parse ack");
        assert!(!ack.ok, "a saturated fetch must be refused");
        assert!(
            ack.reason.as_deref().is_some_and(|r| r.contains("busy")),
            "refusal must explain saturation: {:?}",
            ack.reason
        );

        // With the permit released, the frame would be handled (not refused
        // with a busy ack): capacity is observable again.
        drop(permit);
        assert!(router.has_inbound_capacity().await);
    }
}
