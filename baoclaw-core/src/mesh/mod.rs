// Distributed Fleet Mesh Module Facade (Plan 23A)
//
// Invariant: Sovereign cryptographic identity, mutual Noise XX authenticated transport,
// first-encounter Consent Gate pinning, call attestation, and wire secret scrubbing.

pub mod abort;
pub mod attestation;
pub mod beacon;
pub mod bridge;
pub mod cas;
pub mod dedup;
pub mod discovery;
pub mod extraction;
pub mod framing;
pub mod identity;
pub mod mailbox;
pub mod noise;
pub mod pairing;
pub mod peers;
pub mod router;
pub mod search;
pub mod sync;
pub mod transport;
pub mod wire_scrubber;
pub mod worker;

pub use abort::DistributedAbortHandler;
pub use attestation::{AttestationError, ToolAttestationEnvelope};
pub use beacon::{DiscoveryBeaconPayload, MulticastBeaconChannel, DEFAULT_MULTICAST_ADDR};
pub use bridge::{ActivePeerBridge, MeshEventBridge, MeshSubscriptionFilter};
pub use cas::{
    ArtifactChunkFrame, CasError, CasStagingReceiver, CasStore, FetchArtifactRequest,
    CAS_CHUNK_SIZE,
};
pub use dedup::DedupRingBuffer;
pub use discovery::{MeshDiscoveryManager, MESH_SERVICE_TYPE};
pub use extraction::{ExtractionError, ExtractionGuard};
pub use framing::{
    MeshFrame, MeshFrameCodec, MeshFrameType, AGENT_MAILBOX_STREAM_ID, CAS_STREAM_ID,
    CONSENT_GATE_STREAM_ID, EVENT_BUS_STREAM_ID, FEDERATED_SEARCH_STREAM_ID, MAX_HOPS,
    META_TOOL_STREAM_ID,
};
pub use identity::NodeIdentity;
pub use mailbox::{
    AgentMailbox, AgentMessage, AgentMessageContent, AgentMessageWireDispatcher, MailboxError,
};
pub use noise::{
    compute_sas_code, establish_in_memory_session_pair, HandshakeHello, HandshakeOutcome,
    NoiseError, NoiseSession,
};
pub use pairing::{
    detect_system_capabilities, DiscoveredPeer, FirstEncounterConsentRequest, PairingState,
};
pub use peers::{MeshPeer, PeerKeyStatus, PeerRegistry, TrustTier};
pub use router::{MeshStreamRouter, MeshToolDispatcher, DEFAULT_META_TOOL_TIMEOUT_SECS};
pub use search::{
    merge_with_rrf, FederatedSearchDispatcher, FederatedSearchHandler, FederatedSearchRequest,
    FederatedSearchResponse, FederatedSearchScatter, UnifiedSearchResultItem,
};
pub use sync::{EventCatchupSync, EventSyncRequest, EventSyncResponse};
pub use transport::{MeshClient, MeshServerState, MeshTransportServer, PendingConsentItem};
pub use wire_scrubber::WireScrubber;
pub use worker::MeshWorker;

use serde::{Deserialize, Serialize};

/// Live status summary of the local node and mesh networking layer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshStatus {
    pub enabled: bool,
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub bind_addr: String,
    pub listen_port: u16,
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
}
