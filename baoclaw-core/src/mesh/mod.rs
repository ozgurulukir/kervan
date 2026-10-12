// Distributed Fleet Mesh Module Facade (Plan 23A)
//
// Invariant: Sovereign cryptographic identity, mutual Noise XX authenticated transport,
// first-encounter Consent Gate pinning, call attestation, and wire secret scrubbing.

pub mod attestation;
pub mod beacon;
pub mod discovery;
pub mod framing;
pub mod identity;
pub mod noise;
pub mod pairing;
pub mod peers;
pub mod transport;
pub mod wire_scrubber;

pub use attestation::{AttestationError, ToolAttestationEnvelope};
pub use beacon::{DiscoveryBeaconPayload, MulticastBeaconChannel, DEFAULT_MULTICAST_ADDR};
pub use discovery::{MeshDiscoveryManager, MESH_SERVICE_TYPE};
pub use framing::{MeshFrame, MeshFrameCodec, MeshFrameType};
pub use identity::NodeIdentity;
pub use noise::{compute_sas_code, HandshakeHello, HandshakeOutcome, NoiseError, NoiseSession};
pub use pairing::{
    detect_system_capabilities, DiscoveredPeer, FirstEncounterConsentRequest, PairingState,
};
pub use peers::{MeshPeer, PeerKeyStatus, PeerRegistry, TrustTier};
pub use transport::{MeshClient, MeshServerState, MeshTransportServer, PendingConsentItem};
pub use wire_scrubber::WireScrubber;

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
}
