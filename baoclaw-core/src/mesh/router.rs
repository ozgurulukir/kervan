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
// 3. Inbound `subagent_task` requests verify the caller's tenant boundary
//    (`peer.allows_project`) against the live pinned registry and fail closed
//    with an attested error envelope when refused. Inbound federated-search
//    requests from peers absent from the pinned registry are dropped, and
//    per-item project filtering plus secret scrubbing happen on the answering
//    node before any bytes leave it.
// 4. Worker execution failures are answered with signed error envelopes so
//    the caller's attestation contract stays intact end-to-end.

use super::abort::{DistributedAbortHandler, DistributedAbortSignal};
use super::attestation::ToolAttestationEnvelope;
use super::bridge::{MeshEventBridge, MeshSubscriptionFilter};
use super::framing::{
    MeshFrame, MeshFrameCodec, MeshFrameType, ABORT_SIGNAL_STREAM_ID, AGENT_MAILBOX_STREAM_ID,
    EVENT_BUS_STREAM_ID, FEDERATED_SEARCH_STREAM_ID, META_TOOL_STREAM_ID,
};
use super::identity::NodeIdentity;
use super::mailbox::{
    AgentMailbox, MailboxAck, MailboxEnvelope, MailboxError, MailboxWireDispatcher,
};
use super::noise::{HandshakeOutcome, NoiseSession};
use super::peers::PeerRegistry;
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
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify, RwLock};
use tokio_util::codec::Framed;

/// Default wall-clock ceiling for one cross-host meta-tool call (sub-agent
/// runs are long; the caller-side abort frame is the early-exit path).
pub const DEFAULT_META_TOOL_TIMEOUT_SECS: u64 = 30 * 60;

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
    mailbox: RwLock<Option<Arc<AgentMailbox>>>,
    pending: Mutex<HashMap<String, PendingCall>>,
    pending_searches: Arc<Mutex<HashMap<String, PendingSearch>>>,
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
            mailbox: RwLock::new(None),
            pending: Mutex::new(HashMap::new()),
            pending_searches: Arc::new(Mutex::new(HashMap::new())),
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

    /// Binds the store-and-forward agent mailbox leg (Stream 0x04) and installs
    /// this router as its wire dispatcher, so queued envelopes flush and acks
    /// retire queue entries over live connections.
    pub async fn set_mailbox_leg(self: &Arc<Self>, mailbox: Arc<AgentMailbox>) {
        mailbox
            .set_wire_dispatcher(Arc::new(MeshMailboxDispatcher::new(self.clone())))
            .await;
        *self.mailbox.write().await = Some(mailbox);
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
                let n = node_id.to_string();
                let s = session.clone();
                let r_self = self.clone();
                tokio::spawn(async move {
                    r_self.handle_mailbox_envelope(&n, &s, frame).await;
                });
            }
            MeshFrameType::MailboxAck if frame.stream_id == AGENT_MAILBOX_STREAM_ID => {
                self.handle_mailbox_ack(node_id, session, frame).await;
            }
            MeshFrameType::FederatedSearchRequest
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                let n = node_id.to_string();
                let s = session.clone();
                let r_self = self.clone();
                tokio::spawn(async move {
                    r_self.handle_search_request(&n, &s, frame).await;
                });
            }
            MeshFrameType::FederatedSearchResponse
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                self.resolve_search_response(node_id, session, frame);
            }
            _ => {}
        }
    }

    async fn handle_abort_frame(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
        };
        if let Ok(signal) = serde_json::from_slice::<DistributedAbortSignal>(&plaintext) {
            if self.abort.trigger_abort(&signal.execution_id).await {
                eprintln!(
                    "[mesh-router] Abort propagated from peer '{node_id}' for execution '{}'",
                    signal.execution_id
                );
            }
        }
    }

    /// Serves an inbound Stream 0x04 envelope: peers absent from the pinned
    /// registry are dropped (no open relay), then the mailbox runs the
    /// addressed-to-self, TTL, size, pinned-tier, and attestation gates and
    /// answers with an ack so the at-least-once sender can retire its entry.
    /// A delivered envelope drains into a wake session on this node.
    async fn handle_mailbox_envelope(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(mailbox) = self.mailbox.read().await.clone() else {
            return;
        };
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
        };
        let Ok(envelope) = serde_json::from_slice::<MailboxEnvelope>(&plaintext) else {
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
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
        };
        let Ok(ack) = serde_json::from_slice::<MailboxAck>(&plaintext) else {
            return;
        };
        mailbox.handle_ack(node_id, &ack).await;
    }

    /// Serves an inbound federated search query: fails closed for peers
    /// absent from the pinned registry, executes the local search leg, and
    /// answers with tenant-filtered, secret-scrubbed results.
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
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
        };
        let Ok(request) = serde_json::from_slice::<FederatedSearchRequest>(&plaintext) else {
            return;
        };
        let peer = self.registry.read().await.get_peer(node_id).cloned();
        let Some(peer) = peer else {
            eprintln!(
                "[mesh-router] Dropping federated search from unpinned peer '{node_id}' (tenant boundary, fail-closed)"
            );
            return;
        };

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

    /// Resolves a pending outbound scatter query with an inbound peer
    /// response, correlating by `request_id` (falling back to the node's
    /// oldest pending query for legacy frames without one).
    fn resolve_search_response(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
        };
        let Ok(resp) = serde_json::from_slice::<FederatedSearchResponse>(&plaintext) else {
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
        let Ok(plaintext) = session.decrypt(&frame.payload) else {
            return;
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
        let Ok(request) = serde_json::from_slice::<MetaToolRpcRequest>(&plaintext) else {
            return;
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
            let _ = self
                .send_attested_error(
                    node_id,
                    &request.call_id,
                    "node does not accept remote tool execution (no worker sandbox configured)",
                )
                .await;
            return;
        };

        if request.tool_name == "subagent_task" {
            if let Err(msg) = self.check_tenant(node_id, &request).await {
                let _ = self
                    .send_attested_error(node_id, &request.call_id, &msg)
                    .await;
                return;
            }
        }

        let abort_rx = self.abort.register(&request.call_id).await;
        let ctx = ToolContext {
            cwd: self.sandbox_base.clone().unwrap_or_default(),
            abort_signal: Arc::new(abort_rx),
            locality: request.locality.clone(),
            caller_node_urn: Some(request.caller_node_urn.clone()),
            ..Default::default()
        };

        let outcome = worker.execute_request(request.clone(), &ctx).await;
        self.abort.unregister(&request.call_id).await;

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

    /// Verifies the caller peer is tenant-authorized for the requested project.
    async fn check_tenant(
        &self,
        caller_node_id: &str,
        request: &MetaToolRpcRequest,
    ) -> Result<(), String> {
        let project = request
            .input
            .get("project_slug")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if project.is_empty() {
            return Err(
                "subagent_task request is missing 'project_slug'; refusing remote execution"
                    .to_string(),
            );
        }
        let allowed = {
            let reg = self.registry.read().await;
            reg.get_peer(caller_node_id)
                .map(|p| p.allows_project(project))
                .unwrap_or(false)
        };
        if allowed {
            Ok(())
        } else {
            Err(format!(
                "peer '{caller_node_id}' is not authorized for project '{project}' on this node (tenant boundary, fail-closed)"
            ))
        }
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

    async fn send_ack(&self, target_node_id: &str, ack: &MailboxAck) -> Result<(), MailboxError> {
        let bytes =
            serde_json::to_vec(ack).map_err(|e| MailboxError::Serialization(e.to_string()))?;
        self.router
            .send_encrypted(
                target_node_id,
                AGENT_MAILBOX_STREAM_ID,
                MeshFrameType::MailboxAck,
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
            .dispatch_search("urn:baoclaw:node:absent-peer", &req)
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
}
