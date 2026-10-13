// Multi-Stream Inbound Router & Production Meta-Tool Dispatcher
//
// Invariants:
// 1. One reader task per peer connection routes inbound frames by stream id:
//    Stream 0x03 to the event bridge, Stream 0x05 to pending-response
//    correlation first and the MeshWorker sandbox second, Stream 0x07 to the
//    DistributedAbortHandler. A single writer task drains the per-peer
//    outbound channel, so exactly one task ever writes to the socket.
// 2. Outbound meta-tool RPCs correlate responses by `call_id` and are bounded
//    by a dispatch timeout; inbound results are only accepted for pending
//    calls (anti-replay at the transport layer, in addition to envelope
//    verification at the caller).
// 3. Inbound `subagent_task` requests verify the caller's tenant boundary
//    (`peer.allows_project`) against the live pinned registry and fail closed
//    with an attested error envelope when refused.
// 4. Worker execution failures are answered with signed error envelopes so
//    the caller's attestation contract stays intact end-to-end.

use super::abort::{DistributedAbortHandler, DistributedAbortSignal};
use super::attestation::ToolAttestationEnvelope;
use super::bridge::{MeshEventBridge, MeshSubscriptionFilter};
use super::framing::{
    MeshFrame, MeshFrameCodec, MeshFrameType, CONSENT_GATE_STREAM_ID, EVENT_BUS_STREAM_ID,
    META_TOOL_STREAM_ID,
};
use super::identity::NodeIdentity;
use super::noise::{HandshakeOutcome, NoiseSession};
use super::peers::PeerRegistry;
use super::transport::MeshClient;
use super::worker::MeshWorker;
use crate::tools::builtins::remote_proxy::{
    MetaToolRpcRequest, MetaToolRpcResponse, RemoteToolDispatcher,
};
use crate::tools::trait_def::{ToolContext, ToolError, ToolResult};
use futures::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify, RwLock};
use tokio_util::codec::Framed;

/// Default wall-clock ceiling for one cross-host meta-tool call (sub-agent
/// runs are long; the caller-side abort frame is the early-exit path).
pub const DEFAULT_META_TOOL_TIMEOUT_SECS: u64 = 30 * 60;

struct PendingCall {
    tx: oneshot::Sender<Result<MetaToolRpcResponse, ToolError>>,
    node_id: String,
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
    pending: Mutex<HashMap<String, PendingCall>>,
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
            pending: Mutex::new(HashMap::new()),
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

        self.spawn_conn_tasks(&peer_node_id, &session, rx, stream);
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
                if frame.stream_id == CONSENT_GATE_STREAM_ID {
                    self.handle_abort_frame(node_id, session, frame).await;
                }
            }
            MeshFrameType::MetaToolRpc if frame.stream_id == META_TOOL_STREAM_ID => {
                self.handle_meta_tool_frame(node_id, session, frame).await;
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
                    CONSENT_GATE_STREAM_ID,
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
