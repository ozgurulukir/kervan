// snow Noise_XX Handshake, Automatic Key Exchange & Transport Encryption (Plan 23A)
//
// Invariant: Mutually authenticated, end-to-end encrypted channel with forward secrecy.
// Cryptographically binds Ed25519 sovereign node identity to Noise X25519 static keys.
// Provides Short Authentication String (SAS) PIN generation for First-Encounter Consent Gate.

use super::identity::{hex_encode, NodeIdentity, NODE_URN_PREFIX};
use super::peers::{MeshPeer, PeerKeyStatus, PeerRegistry, TrustTier};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, TransportState};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const NOISE_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// Maximum tolerated clock skew (seconds) for `HandshakeHello` freshness.
/// Generous by design: Noise ephemerals remain the replay defense, this only
/// hardens stale-hello reuse (issue #445).
pub const HELLO_MAX_SKEW_SECS: u64 = 300;

/// Protocol string mixed into every Noise handshake transcript (issue #446).
/// Both peers MUST mix identical prologue bytes or the handshake fails, so
/// the transcript (and its SAS code) is bound to this application context.
pub const MESH_HANDSHAKE_PROLOGUE_PROTOCOL: &[u8] = b"kervan-mesh/1";

/// Role byte appended to the prologue: in this protocol the TCP dialer is
/// always the Noise initiator (XX message order already differentiates the
/// roles; the byte makes the assignment explicit in the transcript).
pub const MESH_HANDSHAKE_ROLE_BYTE: u8 = 0x01;

/// Full handshake prologue mixed into both handshake builders.
pub fn handshake_prologue() -> Vec<u8> {
    let mut prologue = MESH_HANDSHAKE_PROLOGUE_PROTOCOL.to_vec();
    prologue.push(MESH_HANDSHAKE_ROLE_BYTE);
    prologue
}

#[derive(Error, Debug)]
pub enum NoiseError {
    #[error("Snow cryptographic protocol error: {0}")]
    Snow(#[from] snow::Error),
    #[error("Handshake serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Node identity verification failed: {0}")]
    IdentityVerification(String),
    #[error("Key mismatch detected: remote peer presented key different from pinned key!")]
    KeyMismatch {
        pinned_key: String,
        presented_key: String,
    },
    #[error("Peer '{0}' is blocked/untrusted")]
    BlockedPeer(String),
    #[error("Peer '{0}' presented a denylisted key")]
    BlockedKey(String),
    #[error("Invalid handshake state transition: {0}")]
    InvalidState(String),
}

/// Cryptographic hello payload embedded in Noise XX encrypted handshake messages.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandshakeHello {
    pub node_urn: String,
    pub alias: String,
    pub public_key_base64: String,
    pub signature_base64: String,
    pub timestamp: u64,
}

impl HandshakeHello {
    pub fn create(identity: &NodeIdentity, noise_static_pub: &[u8]) -> Result<Self, NoiseError> {
        let timestamp = now_secs();
        // Wire format v2 (issue #445): the timestamp is bound into the signed
        // payload so a stolen signature cannot be replayed stale. Peers are
        // the same binary family (lockstep-shipped daemon + clients), so the
        // format change ships safely.
        let payload =
            signed_hello_payload(&identity.node_urn, &hex_encode(noise_static_pub), timestamp);
        let sig = identity
            .sign(payload.as_bytes())
            .map_err(|e| NoiseError::IdentityVerification(e.to_string()))?;

        Ok(Self {
            node_urn: identity.node_urn.clone(),
            alias: identity.alias.clone(),
            public_key_base64: identity.public_key_base64.clone(),
            signature_base64: BASE64.encode(sig),
            timestamp,
        })
    }

    /// Verifies the hello against the Noise-derived remote static key and
    /// returns the derived Ed25519 verifying key.
    ///
    /// Identity binding (issue #445): the advertised `node_urn` must equal
    /// `NODE_URN_PREFIX` + the lowercase hex of the presented Ed25519 public
    /// key. Because the URN is compared against the hex constructed from the
    /// decoded 32-byte key, an accepted hello necessarily carries a
    /// 64-lowercase-hex node id — no separate shape validation is possible
    /// to bypass. Freshness: the timestamp must sit inside
    /// [`HELLO_MAX_SKEW_SECS`] of local time.
    pub fn verify(&self, expected_noise_static_pub: &[u8]) -> Result<VerifyingKey, NoiseError> {
        let pub_bytes = BASE64
            .decode(&self.public_key_base64)
            .map_err(|e| NoiseError::IdentityVerification(e.to_string()))?;

        if pub_bytes.len() != 32 {
            return Err(NoiseError::IdentityVerification(
                "Ed25519 public key must be 32 bytes".to_string(),
            ));
        }

        let mut key_arr = [0u8; 32];
        key_arr.copy_from_slice(&pub_bytes);
        let vk = VerifyingKey::from_bytes(&key_arr)
            .map_err(|e| NoiseError::IdentityVerification(e.to_string()))?;

        let derived_urn = format!("{}{}", NODE_URN_PREFIX, hex_encode(&pub_bytes));
        if self.node_urn != derived_urn {
            return Err(NoiseError::IdentityVerification(format!(
                "advertised node URN does not bind to the presented signing key \
                 (expected '{derived_urn}')"
            )));
        }

        let now = now_secs();
        if now.abs_diff(self.timestamp) > HELLO_MAX_SKEW_SECS {
            return Err(NoiseError::IdentityVerification(format!(
                "handshake hello timestamp outside the {}s skew window",
                HELLO_MAX_SKEW_SECS
            )));
        }

        let sig_bytes = BASE64
            .decode(&self.signature_base64)
            .map_err(|e| NoiseError::IdentityVerification(e.to_string()))?;

        if sig_bytes.len() != 64 {
            return Err(NoiseError::IdentityVerification(
                "Signature must be 64 bytes".to_string(),
            ));
        }

        let mut sig_arr = [0u8; 64];
        sig_arr.copy_from_slice(&sig_bytes);

        let payload = signed_hello_payload(
            &self.node_urn,
            &hex_encode(expected_noise_static_pub),
            self.timestamp,
        );
        if !NodeIdentity::verify_signature(&vk, payload.as_bytes(), &sig_arr) {
            return Err(NoiseError::IdentityVerification(
                "Ed25519 signature over the hello payload (node URN, Noise static \
                 key, timestamp) is invalid"
                    .to_string(),
            ));
        }

        Ok(vk)
    }
}

/// Canonical signed payload of a handshake hello (issue #445 wire format):
/// `"<node_urn>:<hex(noise_static_pub)>:<timestamp>"`.
fn signed_hello_payload(node_urn: &str, noise_static_hex: &str, timestamp: u64) -> String {
    format!("{node_urn}:{noise_static_hex}:{timestamp}")
}

/// Computes a human-readable SAS verification code (e.g. "742-109") from handshake hash.
pub fn compute_sas_code(handshake_hash: &[u8]) -> String {
    if handshake_hash.len() < 4 {
        return "000-000".to_string();
    }
    let val1 = u16::from_be_bytes([handshake_hash[0], handshake_hash[1]]) % 1000;
    let val2 = u16::from_be_bytes([handshake_hash[2], handshake_hash[3]]) % 1000;
    format!("{:03}-{:03}", val1, val2)
}

/// Active encrypted session wrapper backed by `snow::TransportState`.
pub struct NoiseSession {
    transport: Arc<Mutex<TransportState>>,
    pub remote_peer: MeshPeer,
    /// Lowercase hex of the remote Noise X25519 static key, captured from the
    /// completed handshake. Public key material (exchanged on the wire anyway);
    /// used to key the peer denylist (issue #445).
    remote_noise_static_hex: String,
    /// Single per-session lock shared by every outbound encrypt+enqueue site
    /// (router sends and bridge event forwarding). Noise AEAD nonces are
    /// allocated inside `encrypt()`, so encrypt and channel enqueue must be
    /// atomic across all senders or the peer receives frames out of nonce
    /// order and the session desyncs (#521). Living on the session means every
    /// `Arc<NoiseSession>` clone — router and bridge alike — shares it.
    pub send_lock: Arc<Mutex<()>>,
}

impl NoiseSession {
    pub fn new(transport: TransportState, remote_peer: MeshPeer) -> Self {
        let remote_noise_static_hex = transport
            .get_remote_static()
            .map(hex_encode)
            .unwrap_or_default();
        Self {
            transport: Arc::new(Mutex::new(transport)),
            remote_peer,
            remote_noise_static_hex,
            send_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Hex of the remote Noise static key bound into this session.
    pub fn remote_noise_static_hex(&self) -> &str {
        &self.remote_noise_static_hex
    }

    /// Encrypts an outbound payload into a ciphertext buffer.
    ///
    /// Deliberately NOT poison-tolerant: the Noise transport is stateful
    /// (cipher nonce counters). A poison means a panic mid-cipher-op, and
    /// continuing through `into_inner()` could reuse an AEAD nonce or desync
    /// the session — a cryptographic failure strictly worse than panicking.
    pub fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let mut transport = self.transport.lock().unwrap();
        let mut out = vec![0u8; plaintext.len() + 64];
        let len = transport.write_message(plaintext, &mut out)?;
        out.truncate(len);
        Ok(out)
    }

    /// Decrypts an inbound ciphertext buffer into a plaintext buffer.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let mut transport = self.transport.lock().unwrap();
        let mut out = vec![0u8; ciphertext.len()];
        let len = transport.read_message(ciphertext, &mut out)?;
        out.truncate(len);
        Ok(out)
    }
}

/// Result of a completed or quarantined Noise XX handshake.
#[allow(clippy::large_enum_variant)]
pub enum HandshakeOutcome {
    /// Peer is already pinned and verified. Ready for immediate communication.
    Established(NoiseSession),
    /// First-encounter peer. Suspended pending operator Consent Gate approval.
    Quarantined {
        session: NoiseSession,
        candidate_peer: MeshPeer,
        sas_code: String,
    },
}

/// Builds a new Snow HandshakeState for the initiator.
pub fn build_initiator(identity: &NodeIdentity) -> Result<HandshakeState, NoiseError> {
    let static_secret = identity.derive_noise_static_secret();
    let builder: Builder = Builder::new(NOISE_PATTERN.parse()?);
    // snow 0.10: builder methods validate and return the builder.
    let state = builder
        .prologue(&handshake_prologue())?
        .local_private_key(&static_secret)?
        .build_initiator()?;
    Ok(state)
}

/// Builds a new Snow HandshakeState for the responder.
pub fn build_responder(identity: &NodeIdentity) -> Result<HandshakeState, NoiseError> {
    let static_secret = identity.derive_noise_static_secret();
    let builder: Builder = Builder::new(NOISE_PATTERN.parse()?);
    let state = builder
        .prologue(&handshake_prologue())?
        .local_private_key(&static_secret)?
        .build_responder()?;
    Ok(state)
}

/// Evaluates a verified remote hello against the registry and derives peer metadata.
///
/// `noise_static_pub` is the remote Noise static key observed in the completed
/// handshake (authenticated by the XX exchange itself). Both it and the
/// hello's Ed25519 identity key are checked against the registry's key
/// denylist BEFORE any first-encounter path (issue #445): a blocked party
/// cannot re-enter consent under a fresh node URN.
pub fn evaluate_remote_hello(
    hello: &HandshakeHello,
    registry: &PeerRegistry,
    endpoint: Option<&str>,
    noise_static_pub: &[u8],
) -> Result<(MeshPeer, bool), NoiseError> {
    let node_id = hello
        .node_urn
        .strip_prefix(NODE_URN_PREFIX)
        .unwrap_or(&hello.node_urn);

    if registry.is_key_blocked(&hello.public_key_base64, &hex_encode(noise_static_pub)) {
        return Err(NoiseError::BlockedKey(hello.alias.clone()));
    }

    match registry.verify_peer_key(node_id, &hello.public_key_base64) {
        PeerKeyStatus::PinnedMatch(peer) => {
            if peer.trust_tier == TrustTier::Untrusted {
                return Err(NoiseError::BlockedPeer(peer.alias));
            }
            Ok((peer, false))
        }
        PeerKeyStatus::FirstEncounter => {
            let candidate = MeshPeer {
                node_id: node_id.to_string(),
                node_urn: hello.node_urn.clone(),
                alias: hello.alias.clone(),
                public_key_base64: hello.public_key_base64.clone(),
                trust_tier: TrustTier::Worker,
                endpoints: endpoint.map(|e| vec![e.to_string()]).unwrap_or_default(),
                first_seen_at: now_secs(),
                last_seen_at: now_secs(),
                pinned_at: 0,
                // No projects until the operator approves and scopes them
                // (issue #412): a default of "*" made the tenant boundary a
                // no-op for every freshly pinned peer. `allows_project` fails
                // closed on the empty list.
                allowed_projects: vec![],
                last_seen_seq: 0,
            };
            Ok((candidate, true))
        }
        PeerKeyStatus::KeyMismatch {
            pinned_key_base64,
            presented_key_base64,
        } => Err(NoiseError::KeyMismatch {
            pinned_key: pinned_key_base64,
            presented_key: presented_key_base64,
        }),
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Helper for tests: establishes an encrypted Noise XX session pair in-memory.
pub fn establish_in_memory_session_pair(
    node_a: &NodeIdentity,
    node_b: &NodeIdentity,
) -> (NoiseSession, NoiseSession) {
    let mut initiator = build_initiator(node_a).expect("build initiator");
    let mut responder = build_responder(node_b).expect("build responder");

    let mut buf_msg1 = [0u8; 1024];
    let mut buf_msg2 = [0u8; 1024];
    let mut buf_msg3 = [0u8; 1024];
    let mut payload_buf = [0u8; 1024];

    // 1. Initiator -> Responder
    let len1 = initiator.write_message(&[], &mut buf_msg1).unwrap();
    responder
        .read_message(&buf_msg1[..len1], &mut payload_buf)
        .unwrap();

    // 2. Responder -> Initiator
    let (_, pub_b) = node_b.derive_noise_static_keypair();
    let hello_b = HandshakeHello::create(node_b, &pub_b).expect("create hello b");
    let hello_b_json = serde_json::to_vec(&hello_b).unwrap();
    let len2 = responder
        .write_message(&hello_b_json, &mut buf_msg2)
        .unwrap();
    initiator
        .read_message(&buf_msg2[..len2], &mut payload_buf)
        .unwrap();

    // 3. Initiator -> Responder
    let (_, pub_a) = node_a.derive_noise_static_keypair();
    let hello_a = HandshakeHello::create(node_a, &pub_a).expect("create hello a");
    let hello_a_json = serde_json::to_vec(&hello_a).unwrap();
    let len3 = initiator
        .write_message(&hello_a_json, &mut buf_msg3)
        .unwrap();
    responder
        .read_message(&buf_msg3[..len3], &mut payload_buf)
        .unwrap();

    let peer_b_for_a = MeshPeer {
        node_id: node_b.node_id.clone(),
        node_urn: node_b.node_urn.clone(),
        alias: node_b.alias.clone(),
        public_key_base64: node_b.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: now_secs(),
        last_seen_at: now_secs(),
        pinned_at: now_secs(),
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };

    let peer_a_for_b = MeshPeer {
        node_id: node_a.node_id.clone(),
        node_urn: node_a.node_urn.clone(),
        alias: node_a.alias.clone(),
        public_key_base64: node_a.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: now_secs(),
        last_seen_at: now_secs(),
        pinned_at: now_secs(),
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };

    let session_a = NoiseSession::new(initiator.into_transport_mode().unwrap(), peer_b_for_a);
    let session_b = NoiseSession::new(responder.into_transport_mode().unwrap(), peer_a_for_b);
    (session_a, session_b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_noise_handshake_and_session_encryption() {
        let node_a = NodeIdentity::generate(Some("node-a".to_string()));
        let node_b = NodeIdentity::generate(Some("node-b".to_string()));

        let mut initiator = build_initiator(&node_a).expect("build initiator");
        let mut responder = build_responder(&node_b).expect("build responder");

        let mut buf_msg1 = [0u8; 1024];
        let mut buf_msg2 = [0u8; 1024];
        let mut buf_msg3 = [0u8; 1024];

        // 1. Initiator -> Responder (msg 1: e)
        let len1 = initiator.write_message(&[], &mut buf_msg1).unwrap();
        let mut payload_buf = [0u8; 1024];
        responder
            .read_message(&buf_msg1[..len1], &mut payload_buf)
            .unwrap();

        // 2. Responder -> Initiator (msg 2: e, ee, s, es + Hello)
        let (_, pub_b) = node_b.derive_noise_static_keypair();
        let hello_b = HandshakeHello::create(&node_b, &pub_b).expect("create hello b");
        let hello_b_json = serde_json::to_vec(&hello_b).unwrap();
        let len2 = responder
            .write_message(&hello_b_json, &mut buf_msg2)
            .unwrap();

        let len_read = initiator
            .read_message(&buf_msg2[..len2], &mut payload_buf)
            .unwrap();
        let decoded_hello_b: HandshakeHello =
            serde_json::from_slice(&payload_buf[..len_read]).unwrap();
        assert_eq!(decoded_hello_b.alias, "node-b");
        decoded_hello_b
            .verify(initiator.get_remote_static().unwrap())
            .expect("verify b");

        // 3. Initiator -> Responder (msg 3: s, se + Hello)
        let (_, pub_a) = node_a.derive_noise_static_keypair();
        let hello_a = HandshakeHello::create(&node_a, &pub_a).expect("create hello a");
        let hello_a_json = serde_json::to_vec(&hello_a).unwrap();
        let len3 = initiator
            .write_message(&hello_a_json, &mut buf_msg3)
            .unwrap();

        let len_read_a = responder
            .read_message(&buf_msg3[..len3], &mut payload_buf)
            .unwrap();
        let decoded_hello_a: HandshakeHello =
            serde_json::from_slice(&payload_buf[..len_read_a]).unwrap();
        assert_eq!(decoded_hello_a.alias, "node-a");
        decoded_hello_a
            .verify(responder.get_remote_static().unwrap())
            .expect("verify a");

        // Handshake complete: compute SAS PIN
        let sas_a = compute_sas_code(initiator.get_handshake_hash());
        let sas_b = compute_sas_code(responder.get_handshake_hash());
        assert_eq!(sas_a, sas_b);

        // Transition to transport state
        let transport_a = initiator.into_transport_mode().unwrap();
        let transport_b = responder.into_transport_mode().unwrap();

        let dummy_peer = MeshPeer {
            node_id: "test".to_string(),
            node_urn: "urn:test".to_string(),
            alias: "test".to_string(),
            public_key_base64: "test".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };

        let session_a = NoiseSession::new(transport_a, dummy_peer.clone());
        let session_b = NoiseSession::new(transport_b, dummy_peer);

        // Test authenticated payload encryption
        let secret_msg = b"fleet-mesh-distributed-payload";
        let ciphertext = session_a.encrypt(secret_msg).unwrap();
        let decrypted = session_b.decrypt(&ciphertext).unwrap();
        assert_eq!(decrypted, secret_msg);
    }
}
