// Distributed Fleet Mesh Module Facade (Plan 23A)
//
// Invariant: Sovereign cryptographic identity, mutual Noise XX authenticated transport,
// first-encounter Consent Gate pinning, call attestation, and wire secret scrubbing.

pub mod abort;
pub mod alias_sanitize;
pub mod attestation;
pub mod beacon;
pub mod beacon_diagnostics;
pub mod beacon_rejection_tracker;
mod beacon_txt;
pub mod bridge;
pub mod cas;
pub mod cas_attribution;
pub mod cas_memo;
pub mod cas_publish;
#[cfg(test)]
pub(super) mod cas_test_support;
pub mod cli_args;
mod consent_gate;
pub mod dedup;
pub mod discovery;
pub mod events_feed;
pub mod extraction;
pub mod framing;
mod handshake_io;
pub mod identity;
pub mod legacy_state;
pub mod mailbox;
pub mod noise;
pub mod pairing;
pub mod pairing_resolution;
pub mod peers;
pub mod router;
mod router_cas;
mod router_cas_rx;
mod router_saturation;
pub mod sandbox;
pub mod search;
pub mod stack;
pub mod state;
pub mod sync;
pub mod thread;
pub mod transport;
pub mod wire_scrubber;
pub mod worker;

pub use abort::{AbortOutcome, DistributedAbortHandler};
pub use attestation::{AttestationError, ToolAttestationEnvelope};
pub use beacon::{DiscoveryBeaconPayload, MulticastBeaconChannel, DEFAULT_MULTICAST_ADDR};
pub use beacon_diagnostics::BEACON_WIRE_PROTO;
pub use beacon_rejection_tracker::{
    BeaconRejectionError, BeaconRejectionReason, BeaconRejectionSummary,
};
pub use bridge::{ActivePeerBridge, MeshEventBridge, MeshSubscriptionFilter};
pub use cas::{
    peer_allows_all_projects, ArtifactChunkFrame, CasAck, CasArtifactSource, CasServeHandler,
    CasStagingReceiver, CasStore, CasTransferError, FetchArtifactRequest, CAS_CHUNK_SIZE,
    CAS_MAX_TRANSFER_BYTES, DEFAULT_CAS_BUDGET_BYTES,
};
pub use cli_args::{has_yes_flag, mesh_positionals, parse_projects_flag, parse_tier_flag};
pub use consent_gate::{resolve_identifier, IdentifierFields};
pub use dedup::DedupRingBuffer;
pub use discovery::{MeshDiscoveryManager, MESH_SERVICE_TYPE};
pub use extraction::{ExtractionError, ExtractionGuard};
pub use framing::{
    MeshFrame, MeshFrameCodec, MeshFrameType, ABORT_SIGNAL_STREAM_ID, AGENT_MAILBOX_STREAM_ID,
    CAS_STREAM_ID, EVENT_BUS_STREAM_ID, FEDERATED_SEARCH_STREAM_ID, MAX_HOPS, META_TOOL_STREAM_ID,
};
pub use identity::NodeIdentity;
pub use legacy_state::{
    migrate_legacy_mesh_state, migrate_legacy_mesh_state_with_candidates,
    warn_unimported_cwd_identity,
};
pub use mailbox::{
    node_id_from_urn, AgentMailbox, ArtifactVersionResolver, CatalogArtifactResolver, MailboxAck,
    MailboxDrainOutcome, MailboxEnvelope, MailboxError, MailboxMessageType, MailboxStats,
    MailboxWireDispatcher, DEFAULT_MAILBOX_CAPACITY, DEFAULT_MAILBOX_TTL_SECS, MAILBOX_WAKE_KIND,
    MAX_MAILBOX_PAYLOAD_BYTES, MAX_MAILBOX_TTL_SECS,
};
pub use noise::{
    compute_sas_code, establish_in_memory_session_pair, evaluate_inbound_hello,
    evaluate_remote_hello, HandshakeHello, HandshakeOutcome, NoiseError, NoiseSession,
};
pub use pairing::{detect_system_capabilities, DiscoveredPeer, PairingState, ReachabilityStatus};
pub use pairing_resolution::{is_endpoint_literal, resolve_pair_endpoint};
pub use peers::{
    format_allowed_projects, format_project_denial_hint, normalize_allowed_projects,
    parse_projects_value, refresh_registry, MeshPeer, PeerKeyStatus, PeerRegistry, RegistryReload,
    TrustTier,
};
pub(crate) use router::legs::{CasLeg, RouterLegs, SearchLeg};
pub use router::{
    MeshStreamRouter, MeshToolDispatcher, DEFAULT_INBOUND_HANDLER_CONCURRENCY,
    DEFAULT_META_TOOL_TIMEOUT_SECS, MAX_PENDING_CAS_PER_PEER, MIN_INBOUND_SEARCH_TIER,
};
pub use sandbox::{
    ensure_sandbox_dir, resolve_remote_worktree_base, resolve_remote_worktree_base_in,
};
pub use search::{
    merge_with_rrf, FederatedSearchDispatcher, FederatedSearchHandler, FederatedSearchRequest,
    FederatedSearchResponse, FederatedSearchScatter, UnifiedSearchResultItem,
    MAX_FEDERATED_SEARCH_TOP_K,
};
pub use stack::{MeshStack, MeshStackDeps};
pub use state::{mesh_state_paths, resolve_mesh_state_dir, resolve_mesh_state_dir_in};
pub use sync::{EventCatchupSync, EventSyncRequest, EventSyncResponse};
pub use thread::{
    ArtifactMaterializer, CompactionStats, ContextHandoffPayload, FreshnessMaterializer,
    HandoffArtifactRef, LogicalSessionManager, MaterializedArtifact, RehydrationConfig,
    RehydrationReport, ThreadError, ThreadRehydrator, ThreadStore, ThreadSummary,
    DEFAULT_RECENT_TURNS_KEPT, DEFAULT_REHYDRATION_PROMPT_BUDGET, DEFAULT_THREAD_CAPACITY,
    DEFAULT_THREAD_MESSAGE_CAPACITY, MAX_ARTIFACT_RENDER_CHARS, MAX_TURN_RENDER_CHARS,
};
pub use transport::{MeshClient, MeshServerState, MeshTransportServer, PendingConsentItem};
pub use wire_scrubber::WireScrubber;
pub use worker::MeshWorker;

use crate::permissions::distributed_gate::CrossNodeConsentRequest;
use serde::{Deserialize, Serialize};

/// Live status summary of the local node and mesh networking layer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshStatus {
    pub enabled: bool,
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    /// `None` when no transport listener is actually bound (#1299): the
    /// configured bind address must not be advertised as a live socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_addr: Option<String>,
    /// `None` when no transport listener is actually bound (#1299).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_port: Option<u16>,
    /// Whether the mesh transport server is actually running in this
    /// daemon (#1299) — distinct from the `mesh.enabled` config flag,
    /// which reflects intent only. `enabled` mirrors this field.
    #[serde(default)]
    pub server_running: bool,
    /// Whether a discovery service is actually running in this daemon
    /// (#1299) — the config flag AND a live discovery handle.
    /// `discovery_enabled` mirrors this field.
    #[serde(default)]
    pub discovery_running: bool,
    pub active_peer_count: usize,
    pub pending_consent_count: usize,
    pub pinned_peer_count: usize,
    #[serde(default)]
    pub discovery_enabled: bool,
    #[serde(default)]
    pub discovered_peer_count: usize,
    #[serde(default)]
    pub bridge_active_peer_count: usize,
    #[serde(default)]
    pub bridge_forwarded_event_count: u64,
    #[serde(default)]
    pub bridge_received_event_count: u64,
    /// Elevated inbound tool executions awaiting operator consent (#636).
    #[serde(default)]
    pub pending_tool_consents: Vec<CrossNodeConsentRequest>,
    /// Recent failed discovery beacons grouped by alias/fingerprint/reason (#914).
    #[serde(default)]
    pub beacon_rejections: Vec<BeaconRejectionSummary>,
}
