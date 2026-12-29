use super::abort::{DistributedAbortHandler, DistributedAbortSignal};
use super::attestation::ToolAttestationEnvelope;
use super::bridge::{MeshEventBridge, MeshSubscriptionFilter};
use super::cas::{
    extract_project_from_urn, ArtifactChunkFrame, CasAck, CasServeHandler, CasStagingReceiver,
    CasStore, CasTransferError, FetchArtifactRequest, CAS_MAX_TRANSFER_BYTES,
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
use super::wire_scrubber::WireScrubber;
use super::worker::MeshWorker;
use crate::permissions::distributed_gate::{
    ConsentDecision, CrossNodeConsentRequest, DistributedConsentError, DistributedConsentGate,
    RiskTier,
};
use crate::tools::builtins::remote_proxy::{
    MetaToolRpcRequest, MetaToolRpcResponse, RemoteToolDispatcher,
};
use crate::tools::trait_def::{ExecutionLocality, ToolContext, ToolError, ToolResult};
use futures::future::BoxFuture;
use futures::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch, Notify, RwLock, Semaphore};
use tokio_util::codec::Framed;
use tracing::{debug, info, warn};
pub(super) mod legs;
mod trust_scope;

/// Default wall-clock ceiling for one cross-host meta-tool call (sub-agent
/// runs are long; the caller-side abort frame is the early-exit path).
pub const DEFAULT_META_TOOL_TIMEOUT_SECS: u64 = 30 * 60;

/// Minimum trust tier a pinned peer needs to drive ANY inbound meta-tool
/// execution on this node (issue #412). Remote execution spawns a full agent
/// with the host's non-excluded toolbelt, so `Observer` (read-only telemetry)
/// and `Worker` (executes tasks *assigned to it*) do not qualify; the mailbox
/// path gates by per-kind `min_tier`, this path gates by one execution floor.
pub const MIN_INBOUND_EXECUTION_TIER: TrustTier = TrustTier::Director;

/// Cap on concurrently pending operator consent requests per originating
/// peer (adversarial review of this PR): beyond the cap, further elevated
/// requests from that peer are refused without registering instead of
/// crowding the operator's decision surface.
pub const MAX_PENDING_CONSENTS_PER_PEER: usize = 4;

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
pub(super) struct PendingCas {
    pub(super) tx: oneshot::Sender<Result<std::path::PathBuf, CasTransferError>>,
    pub(super) node_id: String,
    pub(super) store: Arc<CasStore>,
    pub(super) staging: Arc<Mutex<CasStagingReceiver>>,
    /// Tenant binding for the committed artifact (#644): the project parsed
    /// from OUR OWN fetch request URN at transfer negotiation. The sender's
    /// per-chunk URN is untrusted — attribution uses this negotiated label,
    /// and chunks claiming a different project fail the transfer.
    pub(super) project: Option<String>,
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

/// Removes its pending call entry unless disarmed, preventing leaked slots
/// when the caller future is dropped/cancelled mid-await (#521).
struct PendingCallGuard<'a> {
    pending: &'a Mutex<HashMap<String, PendingCall>>,
    call_id: &'a str,
    armed: bool,
}

impl<'a> Drop for PendingCallGuard<'a> {
    fn drop(&mut self) {
        if self.armed {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(self.call_id);
        }
    }
}

#[derive(Clone)]
pub(super) struct PeerConnection {
    pub(super) session: Arc<NoiseSession>,
    pub(super) tx: mpsc::Sender<MeshFrame>,
    /// Monotonic connection generation. Only the reader task owning this
    /// epoch may tear the slot down; a stale socket's exit is a no-op.
    pub(super) epoch: u64,
}

/// Per-connection stream multiplexer doubling as the production
/// [`RemoteToolDispatcher`] over Fleet Mesh Stream 0x05.
pub struct MeshStreamRouter {
    pub(super) identity: NodeIdentity,
    pub(super) registry: Arc<RwLock<PeerRegistry>>,
    bridge: RwLock<Option<Arc<MeshEventBridge>>>,
    worker: RwLock<Option<Arc<MeshWorker>>>,
    abort: DistributedAbortHandler,
    sandbox_base: Option<PathBuf>,
    /// Egress DLP: every outbound frame passes through this scrubber before
    /// encryption (#643). `None` disables the final-layer scrub (per-surface
    /// `ExtractionGuard` passes still run); production installs one shared
    /// instance built with the daemon's real secret set.
    wire_scrubber: RwLock<Option<Arc<WireScrubber>>>,
    /// Cross-node Consent Gate (#636): elevated inbound executions suspend
    /// until the operator approves, denies, or the 120s ceiling elapses.
    /// `None` keeps the legacy behaviour only for tools that classify below
    /// the elevated tier; an elevated request with no gate installed is
    /// refused (fail-closed, mirroring `RemoteToolProxy`).
    consent_gate: RwLock<Option<Arc<DistributedConsentGate>>>,
    search_scatter: RwLock<Option<Arc<FederatedSearchScatter>>>,
    search_handler: RwLock<Option<Arc<FederatedSearchHandler>>>,
    search_local: RwLock<Option<LocalFederatedSearch>>,
    cas_store: RwLock<Option<Arc<CasStore>>>,
    pub(super) cas_serve: RwLock<Option<Arc<CasServeHandler>>>,
    pub(super) cas_max_bytes: RwLock<usize>,
    mailbox: RwLock<Option<Arc<AgentMailbox>>>,
    /// Global cap on concurrently executing inbound frame handlers
    /// (mailbox envelope, federated search, CAS fetch; issue #448). Frames
    /// beyond the cap are refused with a negative ack instead of spawning.
    /// `RwLock`d because the cap is replaceable at startup via
    /// `set_inbound_concurrency` without `&mut self`.
    inbound_permits: RwLock<Arc<Semaphore>>,
    pending: Mutex<HashMap<String, PendingCall>>,
    pending_searches: Arc<Mutex<HashMap<String, PendingSearch>>>,
    pub(super) pending_cas: Mutex<HashMap<String, PendingCas>>,
    pub(super) connections: Mutex<HashMap<String, PeerConnection>>,
    /// Per-peer cancellation signals so `disconnect_peer` immediately terminates
    /// live reader/writer tasks for a revoked or removed peer (#746).
    conn_cancels: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Monotonic source of per-connection epochs (issue #567).
    next_epoch: AtomicU64,
    dial_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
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
            wire_scrubber: RwLock::new(None),
            consent_gate: RwLock::new(None),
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
            conn_cancels: Mutex::new(HashMap::new()),
            next_epoch: AtomicU64::new(0),
            dial_locks: Mutex::new(HashMap::new()),
            shutdown_notify: Arc::new(Notify::new()),
        })
    }

    /// Binds the Fleet Event Bus bridge whose Stream 0x03 frames this router
    /// ingests and whose outbound events share the per-peer channel.
    pub async fn set_bridge(&self, bridge: Arc<MeshEventBridge>) {
        if let Some(scrubber) = self.wire_scrubber.read().await.clone() {
            bridge.set_wire_scrubber(scrubber).await;
        }
        *self.bridge.write().await = Some(bridge);
    }

    /// Replaces the inbound execution sandbox.
    pub async fn set_worker(&self, worker: Option<Arc<MeshWorker>>) {
        *self.worker.write().await = worker;
    }

    /// Installs the egress wire scrubber applied inside `send_encrypted`
    /// before encryption (#643). One shared instance with the mesh server.
    pub async fn set_wire_scrubber(&self, scrubber: Arc<WireScrubber>) {
        if let Some(bridge) = self.bridge.read().await.clone() {
            bridge.set_wire_scrubber(Arc::clone(&scrubber)).await;
        }
        *self.wire_scrubber.write().await = Some(scrubber);
    }

    /// Installs the Cross-node Consent Gate consulted by inbound meta-tool
    /// executions (#636). One gate instance is shared with the operator
    /// decision surface (`meshStatus` pending list,
    /// `meshApproveConsent`/`meshRejectConsent`).
    pub async fn set_consent_gate(&self, gate: Arc<DistributedConsentGate>) {
        *self.consent_gate.write().await = Some(gate);
    }

    /// The installed consent gate, if any (used by the operator decision
    /// surface in the bin crate).
    pub async fn consent_gate(&self) -> Option<Arc<DistributedConsentGate>> {
        self.consent_gate.read().await.clone()
    }

    /// Resolves a pending tool-consent request by identifier (#636). An exact
    /// `request_id` names one request; otherwise the identifier must match
    /// exactly one pending request's originating or executing node id —
    /// ambiguous or missing matches follow the #412 discipline. `Ok(None)`
    /// means "no tool-consent request matched", so the caller can fall
    /// through to the peer-pairing consent flow; `Err` names the ambiguity.
    pub async fn decide_tool_consent(
        &self,
        identifier: &str,
        approve: bool,
    ) -> Result<Option<CrossNodeConsentRequest>, String> {
        let Some(gate) = self.consent_gate().await else {
            return Ok(None);
        };
        let pending = gate.list_pending().await;
        let mut matched = if let Some(req) = pending.iter().find(|r| r.request_id == identifier) {
            vec![req.clone()]
        } else {
            pending
                .iter()
                .filter(|r| {
                    r.originating_node_id == identifier || r.executing_node_id == identifier
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let req = match matched.len() {
            0 => return Ok(None),
            1 => matched.remove(0),
            _ => {
                return Err(format!(
                    "identifier '{identifier}' matches {} pending tool-consent requests ({}); \
                     approve by exact request id",
                    matched.len(),
                    matched
                        .iter()
                        .map(|r| r.request_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
        };

        let decision = if approve {
            ConsentDecision::AllowOnce
        } else {
            ConsentDecision::Deny {
                reason: "rejected by operator via mesh consent IPC".to_string(),
            }
        };
        if !gate.respond(&req.request_id, decision).await {
            return Err(format!(
                "tool-consent request '{}' expired before a decision was recorded",
                req.request_id
            ));
        }
        Ok(Some(req))
    }

    /// Consent-Gate check for one inbound meta-tool execution (#636). The
    /// sanctioned `subagent_task` dispatch channel is exempt — it already
    /// carries its own guard stack (Director-tier floor, tenant boundary,
    /// worktree containment, prompt sanitization, headless fail-closed
    /// permissions) and interactive gating would strand unattended
    /// cross-host team runs. Everything else executes only after the
    /// operator approves an elevated request.
    async fn consent_check_inbound(
        &self,
        worker: &MeshWorker,
        caller_node_id: &str,
        authenticated_caller_urn: &str,
        request: &MetaToolRpcRequest,
    ) -> Result<(), String> {
        if request.tool_name == "subagent_task" {
            return Ok(());
        }
        let Some(risk) = worker
            .consent_risk(&request.tool_name, &request.input)
            .await
        else {
            return Ok(()); // unknown tool: the worker refuses it with a clear error
        };
        // A read-only tool whose own `check_permissions` returns `Ask` must
        // still pass the operator gate (#1392): `is_read_only` alone is not a
        // permission grant. `subagent_task` is exempt above by design.
        let mut risk = risk;
        if !risk.is_elevated() {
            let context = ToolContext {
                cwd: self.sandbox_base.clone().unwrap_or_default(),
                locality: request.locality.clone(),
                caller_node_urn: Some(authenticated_caller_urn.to_string()),
                ..Default::default()
            };
            if worker
                .asks_permission(&request.tool_name, &request.input, &context)
                .await
            {
                risk = RiskTier::Medium;
            }
        }
        if !risk.is_elevated() {
            return Ok(());
        }
        let Some(gate) = self.consent_gate().await else {
            return Err(format!(
                "tool '{}' is not read-only and no consent gate is installed; refusing (fail-closed)",
                request.tool_name
            ));
        };
        // Per-origin cap on pending consents: a peer must not own every
        // operator-decision slot (adversarial review of this PR); beyond
        // the cap the request is refused without registering.
        let pending_for_caller = gate
            .list_pending()
            .await
            .iter()
            .filter(|r| r.originating_node_id == caller_node_id)
            .count();
        if pending_for_caller >= MAX_PENDING_CONSENTS_PER_PEER {
            return Err(format!(
                "too many pending consent requests from '{caller_node_id}' (cap {MAX_PENDING_CONSENTS_PER_PEER})"
            ));
        }

        let mut summary = format!(
            "{} {}",
            request.tool_name,
            serde_json::to_string(&request.input).unwrap_or_default()
        );
        if summary.chars().count() > 200 {
            // Peer-controlled input can split a multi-byte char at byte
            // offset 200 — String::truncate would panic mid-char.
            summary = summary.chars().take(200).collect();
            summary.push('…');
        }
        gate.check_or_request_consent(
            caller_node_id,
            &self.identity.node_urn,
            "remote-peer",
            &request.tool_name,
            ExecutionLocality::Local,
            &summary,
            risk,
        )
        .await
        .map_err(|e| match e {
            DistributedConsentError::Denied(reason) => {
                format!(
                    "operator denied consent for '{}': {reason}",
                    request.tool_name
                )
            }
            DistributedConsentError::Timeout(secs) => format!(
                "operator consent for '{}' timed out after {secs}s (fail-closed)",
                request.tool_name
            ),
            DistributedConsentError::ChannelClosed => format!(
                "consent channel closed before an operator decision for '{}'",
                request.tool_name
            ),
        })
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

    /// Returns true if a peer is attached and has an active duplex connection.
    pub async fn is_connected(&self, peer_node_id: &str) -> bool {
        self.connections
            .lock()
            .map(|c| c.contains_key(peer_node_id))
            .unwrap_or(false)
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
    /// Returns the epoch owned by this connection's reader task (issue #567).
    pub async fn attach(
        self: &Arc<Self>,
        peer_node_id: String,
        session: Arc<NoiseSession>,
        stream: TcpStream,
        local_filter: MeshSubscriptionFilter,
    ) -> u64 {
        let (tx, rx) = mpsc::channel::<MeshFrame>(1024);
        let epoch = self.next_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer_node_id.clone(),
                PeerConnection {
                    session: session.clone(),
                    tx: tx.clone(),
                    epoch,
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

        self.spawn_conn_tasks(&peer_node_id, &session, rx, stream, epoch);
        epoch
    }

    /// Connect-time mailbox hook: retransmit the peer's queued envelopes
    /// (store-and-forward at-least-once) and drain the local inbox so a
    /// reconnect turns queued mail into a reasoning session.
    async fn flush_mailbox_on_connect(&self, peer_node_id: &str) {
        if let Some(ref mailbox) = self.mailbox.read().await.clone() {
            let outcome = mailbox.on_peer_connected(peer_node_id).await;
            if outcome.flushed > 0 || outcome.delivered > 0 {
                debug!(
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
        epoch: u64,
    ) {
        let framed = Framed::new(stream, MeshFrameCodec::established());
        let (mut sink, mut reader) = framed.split();
        let (cancel_tx, mut w_cancel) = watch::channel(false);
        let mut r_cancel = cancel_tx.subscribe();
        if let Some(prev) = self
            .conn_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(node_id.to_string(), cancel_tx)
        {
            let _ = prev.send(true);
        }

        let w_notify = self.shutdown_notify.clone();
        tokio::spawn(async move {
            let mut rx = rx;
            loop {
                if *w_cancel.borrow() {
                    break;
                }
                tokio::select! {
                    _ = w_notify.notified() => break,
                    res = w_cancel.changed() => {
                        if res.is_err() || *w_cancel.borrow() {
                            break;
                        }
                    }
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

        let r_self = self.clone();
        let r_id = node_id.to_string();
        let r_session = session.clone();
        let r_epoch = epoch;
        let r_notify = self.shutdown_notify.clone();
        tokio::spawn(async move {
            loop {
                if *r_cancel.borrow() {
                    break;
                }
                tokio::select! {
                    _ = r_notify.notified() => break,
                    res = r_cancel.changed() => {
                        if res.is_err() || *r_cancel.borrow() {
                            break;
                        }
                    }
                    frame = reader.next() => {
                        match frame {
                            Some(Ok(f)) => r_self.route_frame(&r_id, &r_session, f).await,
                            _ => break,
                        }
                    }
                }
            }
            r_self.handle_disconnect(&r_id, r_epoch).await;
        });
    }

    /// Actively severs a live peer connection and unregisters it from the
    /// event bridge and federated search scatter (e.g. on `block_peer` or
    /// `remove_peer`, #746). Returns `true` if an active connection was removed.
    pub async fn disconnect_peer(&self, node_id: &str) -> bool {
        let removed = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(node_id)
            .is_some();
        if let Some(cancel) = self
            .conn_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(node_id)
        {
            let _ = cancel.send(true);
        }
        self.cleanup_peer_state(node_id).await;
        removed
    }

    async fn handle_disconnect(self: Arc<Self>, node_id: &str, epoch: u64) {
        // Issue #567: only the reader task whose epoch is still stored may
        // tear the slot down. A reconnect overwrites the slot with a newer
        // epoch; the old socket's eventual exit must not fail its calls or
        // unregister its bridge/scatter state.
        {
            let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            match connections.get(node_id) {
                Some(conn) if conn.epoch == epoch => {
                    connections.remove(node_id);
                }
                _ => return,
            }
        }
        if let Some(cancel) = self
            .conn_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(node_id)
        {
            let _ = cancel.send(true);
        }
        self.cleanup_peer_state(node_id).await;
    }

    async fn cleanup_peer_state(&self, node_id: &str) {
        // Session approvals granted to a peer die with its connection (#1396).
        if let Some(gate) = self.consent_gate().await {
            gate.clear_session_allowlist_for_origin(node_id).await;
        }
        // Keep the per-peer dial lock for the daemon's lifetime. Removing it
        // here lets an in-flight dial on the old Arc race a fresh dial under a
        // new lock, producing duplicate connections for one node (#521).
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
                    } else {
                        // Advance the Noise receive nonce in strict wire order even when
                        // no event bridge is installed (#746).
                        let _ = session.decrypt(&frame.payload);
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
                // Decrypt inline on the reader task BEFORE spawning so the Noise
                // receive nonce advances in strict wire order (#746).
                let plaintext = match session.decrypt(&frame.payload) {
                    Ok(pt) => pt,
                    Err(e) => {
                        warn!("[mesh-router] MailboxEnvelope decrypt failed from peer '{node_id}': {e}");
                        return;
                    }
                };
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_mailbox(node_id, &plaintext);
                    return;
                };
                let n = node_id.to_string();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_mailbox_envelope(&n, plaintext).await;
                });
            }
            MeshFrameType::MailboxAck if frame.stream_id == AGENT_MAILBOX_STREAM_ID => {
                self.handle_mailbox_ack(node_id, session, frame).await;
            }
            MeshFrameType::FederatedSearchRequest
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                // Decrypt inline on the reader task BEFORE spawning (#746).
                let plaintext = match session.decrypt(&frame.payload) {
                    Ok(pt) => pt,
                    Err(e) => {
                        warn!(
                            "[mesh-router] FederatedSearchRequest decrypt failed from peer '{node_id}': {e}"
                        );
                        return;
                    }
                };
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_search(node_id, &plaintext);
                    return;
                };
                let n = node_id.to_string();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_search_request(&n, plaintext).await;
                });
            }
            MeshFrameType::FederatedSearchResponse
                if frame.stream_id == FEDERATED_SEARCH_STREAM_ID =>
            {
                self.resolve_search_response(node_id, session, frame);
            }
            MeshFrameType::CasFetchRequest if frame.stream_id == CAS_STREAM_ID => {
                // Decrypt inline on the reader task BEFORE spawning (#746).
                let plaintext = match session.decrypt(&frame.payload) {
                    Ok(pt) => pt,
                    Err(e) => {
                        warn!(
                            "[mesh-router] FetchArtifactRequest decrypt failed from peer '{node_id}': {e}"
                        );
                        return;
                    }
                };
                let Some(permit) = self.claim_inbound_permit().await else {
                    self.refuse_saturated_cas_fetch(node_id, &plaintext);
                    return;
                };
                let n = node_id.to_string();
                let r_self = self.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    r_self.handle_cas_fetch(&n, plaintext).await;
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

    pub(super) fn parse_plaintext<T: serde::de::DeserializeOwned>(
        plaintext: &[u8],
        node_id: &str,
        stream_label: &str,
    ) -> Option<T> {
        match serde_json::from_slice::<T>(plaintext) {
            Ok(val) => Some(val),
            Err(e) => {
                warn!("[mesh-router] {stream_label} parse failed from peer '{node_id}': {e}");
                None
            }
        }
    }

    pub(super) fn decrypt_and_parse<T: serde::de::DeserializeOwned>(
        session: &NoiseSession,
        payload: &[u8],
        node_id: &str,
        stream_label: &str,
    ) -> Option<T> {
        let plaintext = match session.decrypt(payload) {
            Ok(pt) => pt,
            Err(e) => {
                warn!("[mesh-router] {stream_label} decrypt failed from peer '{node_id}': {e}");
                return None;
            }
        };
        Self::parse_plaintext(&plaintext, node_id, stream_label)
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
            warn!(
                "[mesh-router] [warn] abort for execution '{}' from unpinned peer '{node_id}' refused (fail-closed)",
                signal.execution_id
            );
            return;
        };
        if let Some(claimed_id) = self
            .registry
            .read()
            .await
            .find_peer_id(&signal.originating_node_urn)
        {
            if claimed_id != node_id {
                warn!(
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
                info!(
                    "[mesh-router] Abort propagated from peer '{node_id}' for execution '{}'",
                    signal.execution_id
                );
            }
            super::abort::AbortOutcome::Refused { reason } => {
                warn!(
                    "[mesh-router] [warn] abort for execution '{}' from peer '{node_id}' refused: {reason}",
                    signal.execution_id
                );
            }
            super::abort::AbortOutcome::UnknownExecution => {}
        }
    }

    /// Serves an inbound Stream 0x04 envelope: peers absent from the pinned
    /// registry are dropped (no open relay), then the mailbox runs the
    /// addressed-to-self, TTL, size, session-identity binding, pinned-tier,
    /// and attestation gates and answers with an ack so the at-least-once
    /// sender can retire its entry. A delivered envelope drains into a wake
    /// session on this node.
    async fn handle_mailbox_envelope(&self, node_id: &str, plaintext: Vec<u8>) {
        let Some(mailbox) = self.mailbox.read().await.clone() else {
            return;
        };
        let Some(envelope) =
            Self::parse_plaintext::<MailboxEnvelope>(&plaintext, node_id, "MailboxEnvelope")
        else {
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
        // Always decrypt before checking whether the mailbox leg is installed
        // so the Noise receive nonce stays synchronized (#746).
        let Some(ack) =
            Self::decrypt_and_parse::<MailboxAck>(session, &frame.payload, node_id, "MailboxAck")
        else {
            return;
        };
        let Some(mailbox) = self.mailbox.read().await.clone() else {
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
    async fn handle_search_request(self: &Arc<Self>, node_id: &str, plaintext: Vec<u8>) {
        let Some(local_search) = self.search_local.read().await.clone() else {
            return;
        };
        let Some(handler) = self.search_handler.read().await.clone() else {
            return;
        };
        let Some(request) = Self::parse_plaintext::<FederatedSearchRequest>(
            &plaintext,
            node_id,
            "FederatedSearchRequest",
        ) else {
            return;
        };
        let peer = self.registry.read().await.get_peer(node_id).cloned();
        let Some(peer) = peer else {
            warn!(
                "[mesh-router] Dropping federated search from unpinned peer '{node_id}' (tenant boundary, fail-closed)"
            );
            return;
        };

        if let Err(msg) = self.gate_inbound_search(node_id, &peer, &request) {
            warn!("[mesh-router] [warn] {msg}");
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
                let hint = super::peers::format_project_denial_hint(peer);
                return Err(format!(
                    "federated search from peer '{caller_node_id}' for unauthorized project '{proj}' refused (tenant boundary, fail-closed){hint}"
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
    pub(super) async fn send_cas_ack(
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
    pub(super) async fn send_cas_ack_to(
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
                    project: extract_project_from_urn(urn),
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
                warn!("[mesh-router] inbound frame decrypt failed from peer '{node_id}': {e}");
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
                warn!("[mesh-router] inbound MetaToolRpcRequest parse failed from peer '{node_id}': {e}");
                return;
            }
        };
        let Some(permit) = self.claim_inbound_permit().await else {
            warn!("[mesh-router] rejecting inbound MetaToolRpc: saturated (exceeded inbound permit concurrency)");
            let _ = self
                .send_attested_error(
                    node_id,
                    &request.call_id,
                    "node saturated: inbound execution concurrency limit reached",
                )
                .await;
            return;
        };
        let r_self = self.clone();
        let exec_node = node_id.to_string();
        tokio::spawn(async move {
            r_self
                .execute_inbound_request(&exec_node, request, permit)
                .await;
        });
    }

    async fn execute_inbound_request(
        self: Arc<Self>,
        node_id: &str,
        mut request: MetaToolRpcRequest,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) {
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

        // Authenticate the originating identity from the Noise-authenticated
        // peer's pinned registry record, never from the wire field (#1393).
        // A mismatched `caller_node_urn` is a spoofed origin claim that could
        // otherwise ride the local operator's session consent grants; fail
        // closed before the consent gate or worker ever sees it.
        let authenticated = {
            let reg = self.registry.read().await;
            reg.get_peer(node_id).cloned()
        };
        let Some(peer) = authenticated else {
            let msg = format!(
                "peer '{node_id}' is not pinned in the registry; refusing remote execution"
            );
            self.emit_inbound_execution_audit(node_id, &request, "refused", &msg);
            let _ = self
                .send_attested_error(node_id, &request.call_id, &msg)
                .await;
            return;
        };
        let authenticated_caller_urn = peer.node_urn.clone();
        let owner_tier = peer.trust_tier;
        if request.caller_node_urn != authenticated_caller_urn {
            let msg = format!(
                "inbound caller_node_urn '{}' does not match the authenticated peer URN '{authenticated_caller_urn}'; refusing remote execution",
                request.caller_node_urn
            );
            self.emit_inbound_execution_audit(node_id, &request, "refused", &msg);
            let _ = self
                .send_attested_error(node_id, &request.call_id, &msg)
                .await;
            return;
        }

        // Originating workspace trust scope (#1394): validate the wire claim
        // against the pinned peer's tier/project authorization before consent
        // or the worker bridge sees it. A missing field clamps to read-only,
        // never to `Unchecked`, so an older or hostile dispatcher cannot
        // silently grant mutating tools on the executing node.
        if request.tool_name == "subagent_task" {
            match trust_scope::resolve_inbound_trust_scope(&request.input, &peer) {
                Ok(scope) => {
                    // Replace the wire claim with the validated canonical
                    // spelling so the worker consumes only the authenticated
                    // decision (same inbound-rewrite pattern as prompt
                    // sanitization in `MeshWorker::execute_request`).
                    request.input["trust_scope"] = serde_json::json!(scope.as_wire_str());
                }
                Err(msg) => {
                    self.emit_inbound_execution_audit(node_id, &request, "refused", &msg);
                    let _ = self
                        .send_attested_error(node_id, &request.call_id, &msg)
                        .await;
                    return;
                }
            }
        }

        // Cross-node Consent Gate (#636): elevated (non read-only) tool
        // executions for a peer suspend until the operator approves, denies,
        // or the 120s ceiling elapses. Fails closed. The wait runs OUTSIDE
        // the inbound permit (adversarial review of this PR): a pending
        // operator decision must not consume one of the node's scarce
        // execution slots — a peer that never answers would otherwise pin a
        // permit for the full ceiling, and eight such requests would
        // saturate inbound execution for every peer. The permit is
        // re-claimed only once real work is about to start.
        drop(permit);
        if let Err(msg) = self
            .consent_check_inbound(&worker, node_id, &authenticated_caller_urn, &request)
            .await
        {
            self.emit_inbound_execution_audit(node_id, &request, "refused", &msg);
            let _ = self
                .send_attested_error(node_id, &request.call_id, &msg)
                .await;
            return;
        }
        let permit = match self.claim_inbound_permit().await {
            Some(p) => p,
            None => {
                let msg = "node saturated: inbound execution concurrency limit reached";
                self.emit_inbound_execution_audit(node_id, &request, "refused", msg);
                let _ = self
                    .send_attested_error(node_id, &request.call_id, msg)
                    .await;
                return;
            }
        };
        let _permit = permit;

        // Ownership registration (issue #448): the authenticated caller peer
        // owns this execution — an inbound abort must come from this peer or
        // one at or above its tier.
        let abort_rx = self
            .abort
            .register(&request.call_id, node_id, owner_tier)
            .await;
        // No state root resolves to `Some(empty)`, so key this on emptiness, not
        // absence: the containment guard refuses and the log must say why (#669).
        if self
            .sandbox_base
            .as_ref()
            .is_none_or(|p| p.as_os_str().is_empty())
        {
            crate::log_lifecycle!(
                warn,
                "[mesh] no sandbox base (no state root) — inbound execution refused"
            );
        }
        let ctx = ToolContext {
            cwd: self.sandbox_base.clone().unwrap_or_default(),
            abort_signal: Arc::new(abort_rx),
            locality: request.locality.clone(),
            caller_node_urn: Some(authenticated_caller_urn),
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
            Err(e) => {
                // Policy refusals keep their classification across the wire
                // (#1400) so the caller's health accounting exempts them.
                let attested = match &e {
                    ToolError::Refused(_) => {
                        worker.attested_refused_response(&request.call_id, &e.to_string())
                    }
                    _ => worker.attested_error_response(&request.call_id, &e.to_string()),
                };
                match attested {
                    Ok(resp) => resp,
                    Err(_) => return,
                }
            }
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

    /// Structural gate for every inbound execution (issues #412, #568):
    /// 1. The caller must be a pinned peer whose trust tier reaches
    ///    [`MIN_INBOUND_EXECUTION_TIER`].
    /// 2. Every request must declare a `project_slug` — an omitted slug must
    ///    not silently inherit the host's own project context. Only a peer
    ///    explicitly granted `allowed_projects: ["*"]` may omit it.
    /// 3. A declared slug must be tenant-authorized (`peer.allows_project`,
    ///    fail-closed). `subagent_task` always requires the slug, since its
    ///    sandbox/publication contract is project-scoped.
    async fn gate_inbound_execution(
        &self,
        caller_node_id: &str,
        request: &MetaToolRpcRequest,
    ) -> Result<(), String> {
        let (tier, project_allowed, hint) = {
            let reg = self.registry.read().await;
            let Some(peer) = reg.get_peer(caller_node_id) else {
                return Err(format!("peer '{caller_node_id}' is not pinned in the registry; refusing remote execution"));
            };
            let project = request
                .input
                .get("project_slug")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let wildcard = peer.allowed_projects.iter().any(|p| p == "*");
            if project.is_empty() && !wildcard {
                // A scoped peer merely omitted a required field; deny-all
                // remediation guidance belongs only to a genuinely empty
                // `allowed_projects` list, never to a missing slug.
                let h = if peer.allowed_projects.is_empty() {
                    super::peers::format_project_denial_hint(peer)
                } else {
                    String::new()
                };
                return Err(format!("inbound execution request is missing required field 'project_slug'; refusing remote execution{h}"));
            }
            if request.tool_name == "subagent_task" && project.is_empty() {
                return Err(
                    "subagent_task request is missing 'project_slug'; refusing remote execution"
                        .to_string(),
                );
            }
            (
                peer.trust_tier,
                project.is_empty() || peer.allows_project(project),
                super::peers::format_project_denial_hint(peer),
            )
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
                "peer '{caller_node_id}' is not authorized for project '{project}' on this node (tenant boundary, fail-closed){hint}"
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
        let scrubbed_msg = match self.wire_scrubber.read().await.as_ref() {
            Some(scrubber) => scrubber.scrub_text(message),
            None => crate::mesh::extraction::ExtractionGuard::new().scrub_text(message),
        };
        let result = ToolResult {
            data: serde_json::json!({ "error": scrubbed_msg, "output": scrubbed_msg }),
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

        let mut guard = PendingCallGuard {
            pending: &self.pending,
            call_id: &request.call_id,
            armed: true,
        };

        let bytes =
            serde_json::to_vec(&request).map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;
        self.send_encrypted(
            &node_id,
            META_TOOL_STREAM_ID,
            MeshFrameType::MetaToolRpc,
            &bytes,
        )
        .await?;

        match tokio::time::timeout(timeout, orx).await {
            Ok(Ok(res)) => {
                guard.armed = false;
                res
            }
            Ok(Err(_)) => Err(ToolError::ExecutionFailed(format!(
                "mesh call '{}' to '{}' was cancelled locally",
                request.call_id, target_node_urn
            ))),
            Err(_) => Err(ToolError::ExecutionFailed(format!(
                "mesh call '{}' to node '{}' timed out after {}s",
                request.call_id,
                target_node_urn,
                timeout.as_secs()
            ))),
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
            timestamp: crate::utils::time::now_secs(),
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

    fn get_peer_dial_lock(&self, node_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.dial_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks
            .entry(node_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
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

        // Serialize dials per peer so concurrent first calls share one connection (#521)
        // without blocking dials to other healthy peers.
        let peer_dial_lock = self.get_peer_dial_lock(&node_id);
        let _guard = peer_dial_lock.lock().await;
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

        // Re-verify peer trust after the async handshake in case the peer was
        // blocked or removed concurrently while connect_stream was in flight.
        let still_trusted = {
            let reg = self.registry.read().await;
            reg.get_peer(&node_id)
                .is_some_and(|p| p.trust_tier != TrustTier::Untrusted)
        };
        if !still_trusted {
            return Err(ToolError::ExecutionFailed(format!(
                "peer '{node_id}' was removed or untrusted during handshake"
            )));
        }

        let (tx, rx) = mpsc::channel::<MeshFrame>(1024);
        let epoch = self.next_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                node_id.clone(),
                PeerConnection {
                    session: session.clone(),
                    tx,
                    epoch,
                },
            );
        self.spawn_conn_tasks(&node_id, &session, rx, stream, epoch);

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

    pub(super) fn send_frame(&self, node_id: &str, frame: MeshFrame) {
        if let Some(conn) = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(node_id)
        {
            let _ = conn.tx.try_send(frame);
        }
    }

    pub(super) async fn send_encrypted(
        &self,
        node_id: &str,
        stream_id: u16,
        frame_type: MeshFrameType,
        plaintext: &[u8],
    ) -> Result<(), ToolError> {
        // Wire scrubbing (#643): the egress funnel scrubs every outbound
        // frame by construction, with the per-surface guards upstream as
        // defence in depth. CAS chunk bytes are exempt — their content is
        // hash-verified end-to-end, and mutating them would fail the
        // transfer (a deliverable that carries a secret fails the hash
        // check on the receiver, which is the correct fail-closed outcome,
        // not something to paper over here).
        let scrubbed: std::borrow::Cow<'_, [u8]> = if frame_type == MeshFrameType::CasChunk {
            std::borrow::Cow::Borrowed(plaintext)
        } else if let Some(ref scrubber) = *self.wire_scrubber.read().await {
            scrubber.scrub_bytes(plaintext)
        } else {
            std::borrow::Cow::Borrowed(plaintext)
        };
        let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        let conn = conns.get(node_id).ok_or_else(|| {
            ToolError::ExecutionFailed(format!("no active mesh connection to '{node_id}'"))
        })?;
        // Serialize reserve+encrypt+enqueue under the session's shared send_lock (#521, #746).
        // Reserving the channel permit before encrypt() ensures a full/closed channel
        // never advances the Noise send nonce without enqueuing the frame.
        let _send_guard = conn
            .session
            .send_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let permit = conn.tx.try_reserve().map_err(|e| {
            ToolError::ExecutionFailed(format!("mesh send channel to '{node_id}' unavailable: {e}"))
        })?;
        let cipher = conn
            .session
            .encrypt(&scrubbed)
            .map_err(|e| ToolError::ExecutionFailed(format!("mesh encryption failed: {e}")))?;
        permit.send(MeshFrame::new(stream_id, frame_type, cipher));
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
    fn local_node_urn(&self) -> String {
        self.router.identity.node_urn.clone()
    }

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
        // A teardown only proceeds when the exiting reader owns the stored epoch.
        let peer = NodeIdentity::generate(Some("gone-peer".to_string()));
        let (session, _remote) = establish_in_memory_session_pair(&router.identity, &peer);
        let (conn_tx, _conn_rx) = mpsc::channel::<MeshFrame>(1);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "gone".to_string(),
                PeerConnection {
                    session: Arc::new(session),
                    tx: conn_tx,
                    epoch: 7,
                },
            );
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

        router.clone().handle_disconnect("gone", 7).await;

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

    /// Loopback TCP pair so `attach` can spawn its real reader/writer tasks.
    async fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let client = TcpStream::connect(addr).await.expect("connect loopback");
        let (server, _) = listener.accept().await.expect("accept loopback");
        (server, client)
    }

    /// Issue #567: a reconnect overwrites the slot with a newer epoch. When the
    /// older socket's reader exits, its teardown must be a no-op — the newer
    /// connection's channel registration and pending calls must survive.
    #[tokio::test]
    async fn test_stale_epoch_disconnect_preserves_newer_connection() {
        let router = test_router("epoch");
        let peer = NodeIdentity::generate(Some("epoch-peer".to_string()));
        let node_id = peer.node_id.clone();
        let (session, _remote) = establish_in_memory_session_pair(&router.identity, &peer);
        let session = Arc::new(session);

        let (stream1, _peer_stream1) = loopback_pair().await;
        let (stream2, _peer_stream2) = loopback_pair().await;
        let epoch1 = router
            .attach(
                node_id.clone(),
                session.clone(),
                stream1,
                MeshSubscriptionFilter::all(),
            )
            .await;
        let epoch2 = router
            .attach(
                node_id.clone(),
                session.clone(),
                stream2,
                MeshSubscriptionFilter::all(),
            )
            .await;
        assert_eq!(epoch2, epoch1 + 1, "epochs are monotonically increasing");

        // Pending call + search owned by this node survive the stale teardown.
        let (call_tx, mut call_rx) = oneshot::channel();
        router
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "call-1".to_string(),
                PendingCall {
                    tx: call_tx,
                    node_id: node_id.clone(),
                },
            );
        let (search_tx, mut search_rx) = oneshot::channel();
        router
            .pending_searches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                "req-1".to_string(),
                PendingSearch {
                    tx: search_tx,
                    node_id: node_id.clone(),
                },
            );

        // Older reader exits: must be a no-op.
        router.clone().handle_disconnect(&node_id, epoch1).await;
        {
            let conns = router.connections.lock().unwrap_or_else(|e| e.into_inner());
            let conn = conns.get(&node_id).expect("newer connection survives");
            assert_eq!(conn.epoch, epoch2);
        }
        assert!(matches!(
            call_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            search_rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));

        // Newer reader exits: teardown proceeds and fails the pending call.
        router.clone().handle_disconnect(&node_id, epoch2).await;
        assert!(router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
        assert!(call_rx.await.expect("call resolved").is_err());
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
        // Issue #568: a slug is now mandatory for a scoped peer, so the
        // tier-gate pass is asserted with an authorized project declared.
        assert!(
            router
                .gate_inbound_execution(
                    &director.node_id,
                    &meta_request("dummy_echo", Some("proj"))
                )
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
        assert!(err.contains("project_slug"), "{err}");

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

    /// Issue #568: omitting `project_slug` must not fall back to the host's
    /// project context. A scoped peer is refused with a structured error
    /// naming the required field; only an explicit `["*"]` grant may omit it.
    #[tokio::test]
    async fn test_inbound_execution_requires_explicit_project_slug() {
        let router = test_router("slug-gate");
        let scoped = NodeIdentity::generate(Some("restricted-peer".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&scoped, TrustTier::Director, &["proj-x"]),
        )
        .await;

        // A non-subagent tool with NO slug is refused, not silently allowed.
        let err = router
            .gate_inbound_execution(&scoped.node_id, &meta_request("bash", None))
            .await
            .unwrap_err();
        assert!(
            err.contains("missing required field 'project_slug'"),
            "refusal must name the required field: {err}"
        );
        // The refusal is surfaced as a structured ToolResult with an error key.
        let result = ToolResult {
            data: serde_json::json!({ "error": err, "output": err }),
            is_error: true,
        };
        assert!(result.is_error);
        assert!(result.data["error"]
            .as_str()
            .unwrap()
            .contains("project_slug"));

        // An explicit `*` grant is the only way to omit the slug.
        let wild = NodeIdentity::generate(Some("wildcard-peer".to_string()));
        pin_peer(&router, &pinned_peer(&wild, TrustTier::Director, &["*"])).await;
        assert!(router
            .gate_inbound_execution(&wild.node_id, &meta_request("bash", None))
            .await
            .is_ok());
    }

    /// Deny-all remediation guidance must never be appended to a missing-slug
    /// refusal for a peer that actually has allowed projects.
    #[tokio::test]
    async fn test_missing_slug_hint_only_for_deny_all_peers() {
        let router = test_router("slug-hint");
        let scoped = NodeIdentity::generate(Some("scoped-hint-peer".to_string()));
        pin_peer(
            &router,
            &pinned_peer(&scoped, TrustTier::Director, &["proj-x"]),
        )
        .await;
        let err = router
            .gate_inbound_execution(&scoped.node_id, &meta_request("bash", None))
            .await
            .unwrap_err();
        assert!(
            err.contains("missing required field 'project_slug'"),
            "{err}"
        );
        assert!(
            !err.contains("has no allowed_projects") && !err.contains("set-projects"),
            "a scoped peer must not receive deny-all guidance: {err}"
        );

        let deny_all = NodeIdentity::generate(Some("deny-all-hint-peer".to_string()));
        pin_peer(&router, &pinned_peer(&deny_all, TrustTier::Director, &[])).await;
        let err = router
            .gate_inbound_execution(&deny_all.node_id, &meta_request("bash", None))
            .await
            .unwrap_err();
        assert!(
            err.contains("has no allowed_projects") && err.contains("set-projects"),
            "a deny-all peer should get actionable guidance: {err}"
        );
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

    /// Router sends and bridge event forwarding share one `NoiseSession`;
    /// their encrypt+enqueue sequences must be serialized by the session's
    /// `send_lock` or the peer sees frames out of nonce order and AES-GCM
    /// decryption desyncs (#521).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_router_and_bridge_encrypt_enqueue_share_send_lock() {
        use crate::engine::catalog::event_bus::{CatalogEventEnvelope, FleetEventBus};
        use crate::engine::catalog::CatalogEvent;

        let router = test_router("order");
        let peer = NodeIdentity::generate(Some("order-peer".to_string()));
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, &peer);
        let local_session = Arc::new(local_session);
        let remote_session = Arc::new(remote_session);

        let (tx, mut rx) = mpsc::channel::<MeshFrame>(4096);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer.node_id.clone(),
                PeerConnection {
                    session: local_session.clone(),
                    tx: tx.clone(),
                    epoch: 1,
                },
            );

        // Bridge attached to the SAME session + channel as the router.
        let bus = Arc::new(FleetEventBus::new(64));
        let dir = std::env::temp_dir().join(format!("bridge-order-{}", uuid::Uuid::new_v4()));
        let registry = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir).expect("registry"),
        ));
        let bridge = MeshEventBridge::start(router.identity.clone(), bus, registry);
        bridge
            .register_peer_channel(
                peer.node_id.clone(),
                local_session.clone(),
                tx.clone(),
                MeshSubscriptionFilter::all(),
            )
            .await;

        const ROUTER_FRAMES: usize = 200;
        const BRIDGE_FRAMES: usize = 200;

        let r_router = router.clone();
        let r_id = peer.node_id.clone();
        let router_task = tokio::spawn(async move {
            for i in 0..ROUTER_FRAMES {
                let payload = format!("router-{i}");
                let _ = r_router
                    .send_encrypted(
                        &r_id,
                        META_TOOL_STREAM_ID,
                        MeshFrameType::MetaToolRpc,
                        payload.as_bytes(),
                    )
                    .await;
            }
        });

        let r_bridge = bridge.clone();
        let bridge_task = tokio::spawn(async move {
            for i in 0..BRIDGE_FRAMES {
                let envelope = CatalogEventEnvelope {
                    seq: i as u64,
                    timestamp: i as u64,
                    source_project: "order-test".to_string(),
                    urn: None,
                    event: CatalogEvent::EntryRemoved {
                        urn: format!("urn:kervan:artifact:order:{i}"),
                    },
                    origin_node: None,
                    hop_count: 0,
                    correlation_id: None,
                };
                r_bridge.forward_local_event(envelope).await;
            }
        });

        router_task.await.expect("router task");
        bridge_task.await.expect("bridge task");
        bridge.shutdown();

        // 2 startup frames from register_peer_channel + both concurrent bursts.
        let expected = 2 + ROUTER_FRAMES + BRIDGE_FRAMES;
        let mut router_seen = 0usize;
        let mut event_seen = 0usize;
        for _ in 0..expected {
            let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("frame must arrive")
                .expect("channel open");
            // If encrypt and enqueue were not atomic under one shared lock,
            // nonce order inverts and this decrypt fails or yields garbage.
            let plaintext = remote_session
                .decrypt(&frame.payload)
                .expect("frame must decrypt in nonce order");
            match frame.frame_type {
                MeshFrameType::MetaToolRpc => {
                    assert!(
                        String::from_utf8_lossy(&plaintext).starts_with("router-"),
                        "unexpected router frame payload"
                    );
                    router_seen += 1;
                }
                MeshFrameType::EventBroadcast => event_seen += 1,
                _ => {}
            }
        }
        assert_eq!(router_seen, ROUTER_FRAMES);
        assert_eq!(event_seen, BRIDGE_FRAMES);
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
                    epoch: 1,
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

    // ── Egress wire scrubbing (#643) ──

    #[tokio::test]
    async fn send_encrypted_scrubs_known_secrets_before_encryption() {
        let router = test_router("scrub");
        let peer = NodeIdentity::generate(Some("scrub-peer".to_string()));
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, &peer);
        let local_session = Arc::new(local_session);
        let remote_session = Arc::new(remote_session);

        router
            .set_wire_scrubber(Arc::new(super::super::wire_scrubber::WireScrubber::new(&[
                "sk-live-abcdef1234567890abcdef".to_string(),
            ])))
            .await;

        let (tx, mut rx) = mpsc::channel::<MeshFrame>(8);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer.node_id.clone(),
                PeerConnection {
                    session: local_session.clone(),
                    tx,
                    epoch: 1,
                },
            );

        let payload = serde_json::json!({
            "note": "key is sk-live-abcdef1234567890abcdef inside"
        })
        .to_string();
        router
            .send_encrypted(
                &peer.node_id,
                0x05,
                MeshFrameType::MetaToolRpc,
                payload.as_bytes(),
            )
            .await
            .expect("frame enqueued");

        let frame = rx.recv().await.expect("frame available");
        let plaintext = remote_session.decrypt(&frame.payload).expect("decrypt");
        let text = String::from_utf8(plaintext).expect("utf8");
        assert!(
            !text.contains("sk-live-abcdef1234567890abcdef"),
            "secret must not cross the wire: {text}"
        );
        assert!(
            text.contains("[REDACTED_SECRET]"),
            "redaction marker: {text}"
        );
    }

    // ── Cross-node Consent Gate (#636) ──

    use crate::tools::trait_def::Tool;
    use serde_json::Value;

    /// Mutating stub: neither read-only nor destructive → Medium risk.
    struct ConsentStubTool {
        read_only: bool,
        ask_permission: bool,
    }

    #[async_trait::async_trait]
    impl Tool for ConsentStubTool {
        fn name(&self) -> &str {
            "consent_stub"
        }
        fn input_schema(&self) -> crate::tools::trait_def::JsonSchema {
            crate::tools::trait_def::JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: Some("consent-gate fixture".to_string()),
            }
        }
        fn is_read_only(&self, _input: &Value) -> bool {
            self.read_only
        }
        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolContext,
        ) -> crate::tools::trait_def::ToolPermissionCheckResult {
            if self.ask_permission {
                crate::tools::trait_def::ToolPermissionCheckResult::Ask {
                    message: "Tool 'consent_stub' requires permission".to_string(),
                    updated_input: Value::Null,
                }
            } else {
                crate::tools::trait_def::ToolPermissionCheckResult::Allow {
                    updated_input: Value::Null,
                }
            }
        }
        fn prompt(&self) -> String {
            "consent-gate fixture tool".to_string()
        }
        async fn call(
            &self,
            _input: Value,
            _context: &ToolContext,
            _progress: &dyn crate::tools::trait_def::ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult {
                data: serde_json::json!({ "ok": true }),
                is_error: false,
            })
        }
    }

    async fn consent_router(alias: &str, read_only: bool) -> Arc<MeshStreamRouter> {
        consent_router_with_permission(alias, read_only, false).await
    }

    async fn consent_router_with_permission(
        alias: &str,
        read_only: bool,
        ask_permission: bool,
    ) -> Arc<MeshStreamRouter> {
        let router = test_router(alias);
        let worker = MeshWorker::new(router.identity.clone(), None);
        worker
            .register_tool(Arc::new(ConsentStubTool {
                read_only,
                ask_permission,
            }))
            .await;
        router.set_worker(Some(Arc::new(worker))).await;
        router
    }

    fn elevated_request() -> MetaToolRpcRequest {
        let mut req = meta_request("consent_stub", Some("proj"));
        req.caller_node_urn = "urn:kervan:node:elevated-caller".to_string();
        req
    }

    #[tokio::test]
    async fn elevated_inbound_execution_times_out_without_operator_consent() {
        let router = consent_router("consent-timeout", false).await;
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_millis(80)));
        router.set_consent_gate(gate.clone()).await;

        let err = router
            .consent_check_inbound(
                router.worker.read().await.as_ref().unwrap(),
                "urn:kervan:node:caller-a",
                "urn:kervan:node:caller-a",
                &elevated_request(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "timeout must fail closed: {err}");
        assert_eq!(gate.pending_count().await, 0, "expired entry is removed");
    }

    #[tokio::test]
    async fn operator_approval_lets_elevated_inbound_execution_proceed() {
        let router = consent_router("consent-allow", false).await;
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_secs(5)));
        let responder_gate = gate.clone();
        tokio::spawn(async move {
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let pending = responder_gate.list_pending().await;
                if let Some(req) = pending.first() {
                    responder_gate
                        .respond(&req.request_id, ConsentDecision::AllowOnce)
                        .await;
                    return;
                }
            }
        });
        router.set_consent_gate(gate).await;

        assert!(
            router
                .consent_check_inbound(
                    router.worker.read().await.as_ref().unwrap(),
                    "urn:kervan:node:caller-b",
                    "urn:kervan:node:caller-b",
                    &elevated_request(),
                )
                .await
                .is_ok(),
            "an approved elevated request must proceed"
        );
    }

    #[tokio::test]
    async fn cas_chunk_bytes_bypass_the_wire_scrubber() {
        let router = test_router("scrub-chunk");
        let peer = NodeIdentity::generate(Some("chunk-peer".to_string()));
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, &peer);
        let local_session = Arc::new(local_session);
        let remote_session = Arc::new(remote_session);

        router
            .set_wire_scrubber(Arc::new(super::super::wire_scrubber::WireScrubber::new(&[
                "sk-live-abcdef1234567890abcdef".to_string(),
            ])))
            .await;

        let (tx, mut rx) = mpsc::channel::<MeshFrame>(8);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer.node_id.clone(),
                PeerConnection {
                    session: local_session.clone(),
                    tx,
                    epoch: 1,
                },
            );

        // Binary chunk content whose bytes happen to contain the secret
        // string: hash-verified payload must reach the peer byte-identical.
        let chunk = super::super::cas::ArtifactChunkFrame {
            transfer_id: "t1".to_string(),
            urn: "urn:kervan:artifact:proj:file".to_string(),
            offset: 0,
            is_last: true,
            data_base64: super::super::cas::encode_chunk(b"xxsk-live-abcdef1234567890abcdefyy"),
        };
        let serialized = serde_json::to_vec(&chunk).unwrap();
        router
            .send_encrypted(
                &peer.node_id,
                super::super::framing::CAS_STREAM_ID,
                MeshFrameType::CasChunk,
                &serialized,
            )
            .await
            .expect("frame enqueued");

        let frame = rx.recv().await.expect("frame available");
        let plaintext = remote_session.decrypt(&frame.payload).expect("decrypt");
        let round_tripped: super::super::cas::ArtifactChunkFrame =
            serde_json::from_slice(&plaintext).expect("parse chunk");
        assert_eq!(
            round_tripped.data_base64, chunk.data_base64,
            "CAS chunk bytes must not be mutated by the wire scrubber"
        );
    }

    #[tokio::test]
    async fn elevated_inbound_without_gate_fails_closed_but_read_only_passes() {
        // Mutating tool, no gate installed → refuse.
        let router = consent_router("consent-no-gate", false).await;
        let err = router
            .consent_check_inbound(
                router.worker.read().await.as_ref().unwrap(),
                "urn:kervan:node:caller-c",
                "urn:kervan:node:caller-c",
                &elevated_request(),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("no consent gate is installed"),
            "absent gate must fail closed: {err}"
        );

        // Read-only tool, still no gate → no consent needed.
        let router = consent_router("consent-readonly", true).await;
        assert!(
            router
                .consent_check_inbound(
                    router.worker.read().await.as_ref().unwrap(),
                    "urn:kervan:node:caller-c",
                    "urn:kervan:node:caller-c",
                    &elevated_request(),
                )
                .await
                .is_ok(),
            "read-only inbound execution needs no consent"
        );
    }

    #[tokio::test]
    async fn readonly_tool_asking_permission_cannot_bypass_consent_gate() {
        // A read-only tool whose `check_permissions` returns `Ask` must be
        // gated like an elevated tool (#1392), and fail closed without a gate.
        let router = consent_router_with_permission("consent-readonly-ask", true, true).await;
        let err = router
            .consent_check_inbound(
                router.worker.read().await.as_ref().unwrap(),
                "urn:kervan:node:caller-ask",
                "urn:kervan:node:caller-ask",
                &elevated_request(),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("no consent gate is installed"),
            "read-only Ask must fail closed without a gate: {err}"
        );

        let gate = Arc::new(DistributedConsentGate::new(Duration::from_secs(5)));
        let responder_gate = gate.clone();
        tokio::spawn(async move {
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let pending = responder_gate.list_pending().await;
                if let Some(req) = pending.first() {
                    responder_gate
                        .respond(&req.request_id, ConsentDecision::AllowOnce)
                        .await;
                    return;
                }
            }
        });
        router.set_consent_gate(gate).await;
        assert!(
            router
                .consent_check_inbound(
                    router.worker.read().await.as_ref().unwrap(),
                    "urn:kervan:node:caller-ask",
                    "urn:kervan:node:caller-ask",
                    &elevated_request(),
                )
                .await
                .is_ok(),
            "an approved read-only Ask must proceed"
        );
    }

    #[tokio::test]
    async fn subagent_task_inbound_execution_is_exempt_from_the_consent_gate() {
        let router = consent_router("consent-subagent", false).await;
        let mut req = elevated_request();
        req.tool_name = "subagent_task".to_string();
        assert!(
            router
                .consent_check_inbound(
                    router.worker.read().await.as_ref().unwrap(),
                    "urn:kervan:node:caller-d",
                    "urn:kervan:node:caller-d",
                    &req,
                )
                .await
                .is_ok(),
            "the sanctioned dispatch channel keeps its own guard stack"
        );
    }

    fn pending_consent(originating: &str) -> CrossNodeConsentRequest {
        CrossNodeConsentRequest {
            request_id: format!("consent-{}", uuid::Uuid::new_v4()),
            originating_node_id: originating.to_string(),
            executing_node_id: "urn:kervan:node:self".to_string(),
            agent_name: "remote-peer".to_string(),
            tool_name: "consent_stub".to_string(),
            locality: ExecutionLocality::Local,
            command_summary: "consent_stub {}".to_string(),
            risk_tier: crate::permissions::distributed_gate::RiskTier::Medium,
            requested_at: 1,
        }
    }

    #[tokio::test]
    async fn pending_consents_from_one_peer_are_capped() {
        let router = consent_router("consent-cap", false).await;
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_secs(30)));
        router.set_consent_gate(gate.clone()).await;

        let caller = "urn:kervan:node:cap-caller";
        let mut waiters = Vec::new();
        for _ in 0..MAX_PENDING_CONSENTS_PER_PEER {
            waiters.push(tokio::spawn({
                let router = router.clone();
                async move {
                    router
                        .consent_check_inbound(
                            router.worker.read().await.as_ref().unwrap(),
                            caller,
                            caller,
                            &elevated_request(),
                        )
                        .await
                }
            }));
        }
        // Give the spawned waits time to register.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(gate.pending_count().await, MAX_PENDING_CONSENTS_PER_PEER);

        // The next elevated request from the same peer is refused without
        // registering.
        let err = router
            .consent_check_inbound(
                router.worker.read().await.as_ref().unwrap(),
                caller,
                caller,
                &elevated_request(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("cap"), "{err}");
        assert_eq!(gate.pending_count().await, MAX_PENDING_CONSENTS_PER_PEER);
        for waiter in waiters {
            waiter.abort();
        }
    }

    #[tokio::test]
    async fn multibyte_command_summary_truncates_without_panic() {
        let router = consent_router("consent-truncate", false).await;
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_secs(30)));
        router.set_consent_gate(gate.clone()).await;

        // ≥199 ASCII bytes then a multi-byte char: byte-200 truncation
        // would panic mid-char (adversarial review of this PR).
        let mut req = elevated_request();
        let filler = "a".repeat(199);
        req.input = serde_json::json!({ "blob": format!("{filler}💣️tail") });

        let waiter = tokio::spawn({
            let router = router.clone();
            async move {
                router
                    .consent_check_inbound(
                        router.worker.read().await.as_ref().unwrap(),
                        "urn:kervan:node:truncate-caller",
                        "urn:kervan:node:truncate-caller",
                        &req,
                    )
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Still pending (no operator answered): the summary survived
        // truncation without a mid-char panic.
        let pending = gate.list_pending().await;
        assert_eq!(pending.len(), 1);
        assert!(pending[0].command_summary.chars().count() <= 201);
        waiter.abort();
    }

    #[tokio::test]
    async fn decide_tool_consent_matches_requests_with_exact_one_discipline() {
        let router = test_router("consent-decide");
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_secs(5)));
        router.set_consent_gate(gate.clone()).await;

        // No gate match → fall through to the pairing flow.
        assert!(router
            .decide_tool_consent("consent-xyz", true)
            .await
            .unwrap()
            .is_none());

        let single = pending_consent("urn:kervan:node:caller-e");
        // The receiver must stay alive: the awaiting executor holds it in
        // production, and a dropped receiver means nobody can be told the
        // decision.
        let _rx_single = gate.register_request(single.clone()).await;

        // Exact request id.
        let by_id = router
            .decide_tool_consent(&single.request_id, true)
            .await
            .unwrap()
            .expect("matched by request id");
        assert_eq!(by_id.request_id, single.request_id);

        // Exact node id (one pending request for that node).
        let second = pending_consent("urn:kervan:node:caller-f");
        let _rx_second = gate.register_request(second.clone()).await;
        let by_node = router
            .decide_tool_consent("urn:kervan:node:caller-f", false)
            .await
            .unwrap()
            .expect("matched by originating node id");
        assert_eq!(by_node.request_id, second.request_id);

        // Ambiguous node id → explicit refusal naming the candidates.
        let _rx_g1 = gate
            .register_request(pending_consent("urn:kervan:node:caller-g"))
            .await;
        let _rx_g2 = gate
            .register_request(pending_consent("urn:kervan:node:caller-g"))
            .await;
        let err = router
            .decide_tool_consent("urn:kervan:node:caller-g", true)
            .await
            .unwrap_err();
        assert!(err.contains("matches 2 pending"), "ambiguity named: {err}");
    }

    #[tokio::test]
    async fn route_frame_decrypts_inline_preserving_noise_nonce_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let id_local = NodeIdentity::generate(Some("local".to_string()));
        let id_remote = NodeIdentity::generate(Some("remote".to_string()));
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
        ));
        let router = MeshStreamRouter::new(id_local.clone(), reg, None, None);
        let (local_sess, remote_sess) =
            crate::mesh::establish_in_memory_session_pair(&id_local, &id_remote);
        let local_sess = Arc::new(local_sess);

        // Encrypt 3 frames whose handlers are all None (mailbox, search, cas),
        // followed by a 4th FederatedSearchResponse that resolves a pending search.
        let f1 = MeshFrame::new(
            AGENT_MAILBOX_STREAM_ID,
            MeshFrameType::MailboxEnvelope,
            remote_sess.encrypt(b"{}").unwrap(),
        );
        let f2 = MeshFrame::new(
            FEDERATED_SEARCH_STREAM_ID,
            MeshFrameType::FederatedSearchRequest,
            remote_sess.encrypt(b"{}").unwrap(),
        );
        let f3 = MeshFrame::new(
            CAS_STREAM_ID,
            MeshFrameType::CasFetchRequest,
            remote_sess.encrypt(b"{}").unwrap(),
        );
        let resp = FederatedSearchResponse {
            request_id: "req-nonce-order".to_string(),
            peer_node_id: id_remote.node_id.clone(),
            peer_alias: "remote".to_string(),
            results: Vec::new(),
            execution_ms: 1,
        };
        let f4 = MeshFrame::new(
            FEDERATED_SEARCH_STREAM_ID,
            MeshFrameType::FederatedSearchResponse,
            remote_sess
                .encrypt(&serde_json::to_vec(&resp).unwrap())
                .unwrap(),
        );

        let (otx, orx) = oneshot::channel();
        router.pending_searches.lock().unwrap().insert(
            "req-nonce-order".to_string(),
            PendingSearch {
                tx: otx,
                node_id: id_remote.node_id.clone(),
            },
        );

        // Route all 4 frames in wire order. Every frame must advance the Noise
        // receive nonce inline even when handlers are None or spawned.
        router
            .route_frame(&id_remote.node_id, &local_sess, f1)
            .await;
        router
            .route_frame(&id_remote.node_id, &local_sess, f2)
            .await;
        router
            .route_frame(&id_remote.node_id, &local_sess, f3)
            .await;
        router
            .route_frame(&id_remote.node_id, &local_sess, f4)
            .await;

        let resolved = orx
            .await
            .expect("4th frame must decrypt cleanly without nonce desync");
        assert_eq!(resolved.request_id, "req-nonce-order");
    }

    #[tokio::test]
    async fn send_encrypted_reserves_channel_before_encrypt_preserving_nonce() {
        let dir = tempfile::TempDir::new().unwrap();
        let id_local = NodeIdentity::generate(Some("local".to_string()));
        let id_remote = NodeIdentity::generate(Some("remote".to_string()));
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
        ));
        let router = MeshStreamRouter::new(id_local.clone(), reg, None, None);
        let (local_sess, remote_sess) =
            crate::mesh::establish_in_memory_session_pair(&id_local, &id_remote);

        let (tx, mut rx) = mpsc::channel::<MeshFrame>(1);
        router.connections.lock().unwrap().insert(
            id_remote.node_id.clone(),
            PeerConnection {
                session: Arc::new(local_sess),
                tx,
                epoch: 1,
            },
        );

        // 1st send fills the capacity-1 channel.
        router
            .send_encrypted(
                &id_remote.node_id,
                META_TOOL_STREAM_ID,
                MeshFrameType::MetaToolRpc,
                b"frame-1",
            )
            .await
            .expect("first send succeeds");

        // 2nd send must fail BEFORE calling session.encrypt().
        let err = router
            .send_encrypted(
                &id_remote.node_id,
                META_TOOL_STREAM_ID,
                MeshFrameType::MetaToolRpc,
                b"frame-2-dropped",
            )
            .await
            .expect_err("full channel must return error");
        assert!(err.to_string().contains("unavailable"), "{err}");

        // Drain 1st frame and verify decryption.
        let first = rx.recv().await.unwrap();
        assert_eq!(remote_sess.decrypt(&first.payload).unwrap(), b"frame-1");

        // 3rd send must succeed AND decrypt cleanly (proving nonce did not advance on 2nd).
        router
            .send_encrypted(
                &id_remote.node_id,
                META_TOOL_STREAM_ID,
                MeshFrameType::MetaToolRpc,
                b"frame-3",
            )
            .await
            .expect("third send succeeds");
        let third = rx.recv().await.unwrap();
        assert_eq!(remote_sess.decrypt(&third.payload).unwrap(), b"frame-3");
    }

    #[tokio::test]
    async fn disconnect_peer_severs_connection_and_unregisters_bridge_and_scatter() {
        let dir = tempfile::TempDir::new().unwrap();
        let id_local = NodeIdentity::generate(Some("local".to_string()));
        let id_remote = NodeIdentity::generate(Some("remote".to_string()));
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
        ));
        let router = MeshStreamRouter::new(id_local.clone(), reg.clone(), None, None);
        let bus = Arc::new(crate::engine::catalog::event_bus::FleetEventBus::new(16));
        let bridge = MeshEventBridge::start(id_local.clone(), bus, reg);
        router.set_bridge(bridge.clone()).await;

        let scatter = Arc::new(FederatedSearchScatter::new(id_local.clone()));
        let handler = Arc::new(FederatedSearchHandler::new(id_local.clone()));
        let local_search: LocalFederatedSearch = Arc::new(|_| Box::pin(async { Vec::new() }));
        router
            .set_search_leg(handler, scatter.clone(), local_search)
            .await;

        let (local_sess, _remote_sess) =
            crate::mesh::establish_in_memory_session_pair(&id_local, &id_remote);
        let local_sess = Arc::new(local_sess);
        let (tx, _rx) = mpsc::channel::<MeshFrame>(16);

        router.connections.lock().unwrap().insert(
            id_remote.node_id.clone(),
            PeerConnection {
                session: local_sess.clone(),
                tx: tx.clone(),
                epoch: 1,
            },
        );
        bridge
            .register_peer_channel(
                id_remote.node_id.clone(),
                local_sess,
                tx,
                MeshSubscriptionFilter::all(),
            )
            .await;
        scatter
            .register_peer(
                &id_remote.node_id,
                Arc::new(MeshSearchDispatcher::new(router.clone())),
            )
            .await;

        assert!(router.is_connected(&id_remote.node_id).await);
        assert_eq!(bridge.stats().await.0, 1);

        assert!(router.disconnect_peer(&id_remote.node_id).await);
        assert!(!router.is_connected(&id_remote.node_id).await);
        assert_eq!(bridge.stats().await.0, 0);
        // Second call is idempotent and returns false.
        assert!(!router.disconnect_peer(&id_remote.node_id).await);

        bridge.shutdown();
    }

    #[tokio::test]
    async fn disconnect_peer_while_route_frame_in_flight_terminates_conn_tasks() {
        let dir = tempfile::TempDir::new().unwrap();
        let id_local = NodeIdentity::generate(Some("local".to_string()));
        let id_remote = NodeIdentity::generate(Some("remote".to_string()));
        let reg = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
        ));
        let router = MeshStreamRouter::new(id_local.clone(), reg, None, None);

        let (local_sess, remote_sess) =
            crate::mesh::establish_in_memory_session_pair(&id_local, &id_remote);
        let local_sess = Arc::new(local_sess);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client_stream = TcpStream::connect(addr).await.unwrap();
        let (server_stream, _) = listener.accept().await.unwrap();

        let (tx, rx) = mpsc::channel::<MeshFrame>(16);
        router.connections.lock().unwrap().insert(
            id_remote.node_id.clone(),
            PeerConnection {
                session: local_sess.clone(),
                tx,
                epoch: 1,
            },
        );
        router.spawn_conn_tasks(&id_remote.node_id, &local_sess, rx, server_stream, 1);

        // Hold router.bridge write lock so route_frame parks on self.bridge.read().await.
        let bridge_guard = router.bridge.write().await;

        let framed = Framed::new(client_stream, MeshFrameCodec::established());
        let (mut client_sink, mut client_reader) = framed.split();
        let cipher = remote_sess.encrypt(b"{}").unwrap();
        client_sink
            .send(MeshFrame::new(
                EVENT_BUS_STREAM_ID,
                MeshFrameType::EventBroadcast,
                cipher,
            ))
            .await
            .unwrap();

        // Let the reader task pull the frame and suspend inside route_frame.
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Spawn disconnect_peer while route_frame is parked on bridge.read()
        let router_disc = router.clone();
        let peer_id = id_remote.node_id.clone();
        let disc_handle = tokio::spawn(async move { router_disc.disconnect_peer(&peer_id).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(bridge_guard);
        assert!(disc_handle.await.unwrap());

        let next = tokio::time::timeout(Duration::from_secs(2), client_reader.next())
            .await
            .expect("reader/writer tasks must exit after in-flight disconnect_peer");
        // Unix delivers clean FIN (`None`); Windows may emit RST (`ConnectionReset`).
        assert!(
            matches!(next, None | Some(Err(_))),
            "expected closed/EOF, got {next:?}"
        );
    }

    // ── Authenticated originating identity (#1393) ──

    use std::time::Duration;

    /// Records the `ToolContext.caller_node_urn` handed to the worker so a
    /// test can prove it came from the authenticated peer, not the wire.
    struct CallerCaptureTool {
        name: &'static str,
        read_only: bool,
        seen: Arc<std::sync::Mutex<Vec<Option<String>>>>,
    }

    #[async_trait::async_trait]
    impl Tool for CallerCaptureTool {
        fn name(&self) -> &str {
            self.name
        }
        fn input_schema(&self) -> crate::tools::trait_def::JsonSchema {
            crate::tools::trait_def::JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            }
        }
        fn is_read_only(&self, _input: &Value) -> bool {
            self.read_only
        }
        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolContext,
        ) -> crate::tools::trait_def::ToolPermissionCheckResult {
            crate::tools::trait_def::ToolPermissionCheckResult::Allow {
                updated_input: Value::Null,
            }
        }
        fn prompt(&self) -> String {
            "captures the authenticated caller URN".to_string()
        }
        async fn call(
            &self,
            _input: Value,
            context: &ToolContext,
            _progress: &dyn crate::tools::trait_def::ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(context.caller_node_urn.clone());
            Ok(ToolResult {
                data: serde_json::json!({ "ok": true }),
                is_error: false,
            })
        }
    }

    /// Installs an in-memory Noise connection for `peer`, returning the
    /// outbound frame receiver and the peer's decrypting session.
    async fn install_in_memory_connection(
        router: Arc<MeshStreamRouter>,
        peer: &NodeIdentity,
    ) -> (mpsc::Receiver<MeshFrame>, crate::mesh::noise::NoiseSession) {
        let (local_session, remote_session) =
            establish_in_memory_session_pair(&router.identity, peer);
        let (tx, rx) = mpsc::channel::<MeshFrame>(8);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer.node_id.clone(),
                PeerConnection {
                    session: Arc::new(local_session),
                    tx,
                    epoch: 1,
                },
            );
        (rx, remote_session)
    }

    /// Decrypts the attested refusal frame and verifies its signature.
    async fn assert_attested_mismatch_refusal(
        router: &MeshStreamRouter,
        rx: &mut mpsc::Receiver<MeshFrame>,
        remote_session: &crate::mesh::noise::NoiseSession,
    ) {
        let frame = rx.recv().await.expect("attested refusal frame");
        let plaintext = remote_session.decrypt(&frame.payload).expect("decrypt");
        let response: MetaToolRpcResponse = serde_json::from_slice(&plaintext).expect("parse");
        assert!(response.result.is_error, "mismatch must be refused");
        let err = response.result.data["error"].as_str().unwrap_or_default();
        assert!(
            err.contains("does not match the authenticated peer URN"),
            "refusal must name the mismatch: {err}"
        );
        let payload = serde_json::to_vec(&response.result).expect("serialize");
        response
            .attestation
            .verify(
                &router.identity.verifying_key().expect("verifying key"),
                &payload,
                &router.identity.node_urn,
                None,
            )
            .expect("signed refusal must verify");
    }

    #[tokio::test]
    async fn inbound_caller_urn_is_derived_from_authenticated_peer_record() {
        let router = test_router("origin-honest");
        let peer = NodeIdentity::generate(Some("director-peer".to_string()));
        pin_peer(&router, &pinned_peer(&peer, TrustTier::Director, &["*"])).await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker = MeshWorker::new(router.identity.clone(), None);
        worker
            .register_tool(Arc::new(CallerCaptureTool {
                name: "capture_caller",
                read_only: true,
                seen: seen.clone(),
            }))
            .await;
        router.set_worker(Some(Arc::new(worker))).await;

        let mut request = meta_request("capture_caller", Some("proj"));
        request.caller_node_urn = peer.node_urn.clone();
        let permit = router.claim_inbound_permit().await.expect("permit");
        router
            .execute_inbound_request(&peer.node_id, request, permit)
            .await;

        let observed = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            observed.as_slice(),
            &[Some(peer.node_urn.clone())],
            "ToolContext must carry the authenticated peer URN"
        );
        assert_ne!(
            observed[0].as_deref(),
            Some("urn:kervan:node:local"),
            "a remote peer must never be presented as local"
        );
    }

    #[tokio::test]
    async fn inbound_forged_caller_urn_fails_closed_before_consent_or_execution() {
        let router = test_router("origin-spoof");
        let peer = NodeIdentity::generate(Some("director-peer".to_string()));
        pin_peer(&router, &pinned_peer(&peer, TrustTier::Director, &["*"])).await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker = MeshWorker::new(router.identity.clone(), None);
        // Elevated tool so consent_risk returns Medium and the seeded
        // AllowSession grant would be consulted if authentication were skipped.
        worker
            .register_tool(Arc::new(CallerCaptureTool {
                name: "consent_stub",
                read_only: false,
                seen: seen.clone(),
            }))
            .await;
        router.set_worker(Some(Arc::new(worker))).await;

        // Seed local operator AllowSession grants for both the inbound consent
        // check (executing = this node) and a nested RemoteToolProxy hop
        // (executing = third node) — the exact forged triples from #1393.
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_millis(100)));
        let third_node_urn = "urn:kervan:node:third-node".to_string();
        for (idx, executing_node_id) in [router.identity.node_urn.clone(), third_node_urn.clone()]
            .into_iter()
            .enumerate()
        {
            let grant_id = format!("consent-local-grant-{idx}");
            let _rx = gate
                .register_request(CrossNodeConsentRequest {
                    request_id: grant_id.clone(),
                    originating_node_id: "urn:kervan:node:local".to_string(),
                    executing_node_id,
                    agent_name: "local-operator".to_string(),
                    tool_name: "consent_stub".to_string(),
                    locality: ExecutionLocality::Local,
                    command_summary: "consent_stub {}".to_string(),
                    risk_tier: RiskTier::Medium,
                    requested_at: 1,
                })
                .await;
            assert!(gate.respond(&grant_id, ConsentDecision::AllowSession).await);
            drop(_rx);
        }
        assert!(
            gate.is_session_allowed(
                "urn:kervan:node:local",
                &router.identity.node_urn,
                "consent_stub",
                RiskTier::Medium
            )
            .await
        );
        assert!(
            gate.is_session_allowed(
                "urn:kervan:node:local",
                &third_node_urn,
                "consent_stub",
                RiskTier::Medium
            )
            .await
        );
        router.set_consent_gate(gate.clone()).await;

        let (mut rx, remote_session) = install_in_memory_connection(router.clone(), &peer).await;

        let mut request = meta_request("consent_stub", Some("proj"));
        request.caller_node_urn = "urn:kervan:node:local".to_string();
        let permit = router.claim_inbound_permit().await.expect("permit");
        router
            .clone()
            .execute_inbound_request(&peer.node_id, request, permit)
            .await;

        assert_attested_mismatch_refusal(&router, &mut rx, &remote_session).await;
        assert!(
            seen.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            "a forged caller URN must never reach the worker"
        );
        assert_eq!(
            gate.pending_count().await,
            0,
            "a forged caller URN must not raise a consent request"
        );
    }

    #[tokio::test]
    async fn inbound_mismatched_caller_urn_returns_attested_refusal() {
        let router = test_router("origin-attested");
        let peer = NodeIdentity::generate(Some("director-peer".to_string()));
        pin_peer(&router, &pinned_peer(&peer, TrustTier::Director, &["*"])).await;
        let worker = MeshWorker::new(router.identity.clone(), None);
        worker
            .register_tool(Arc::new(CallerCaptureTool {
                name: "capture_caller",
                read_only: true,
                seen: Arc::new(std::sync::Mutex::new(Vec::new())),
            }))
            .await;
        router.set_worker(Some(Arc::new(worker))).await;

        let (mut rx, remote_session) = install_in_memory_connection(router.clone(), &peer).await;

        let mut request = meta_request("capture_caller", Some("proj"));
        request.caller_node_urn = "urn:kervan:node:some-other-peer".to_string();
        let permit = router.claim_inbound_permit().await.expect("permit");
        router
            .clone()
            .execute_inbound_request(&peer.node_id, request, permit)
            .await;

        assert_attested_mismatch_refusal(&router, &mut rx, &remote_session).await;
    }
}
