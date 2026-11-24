// Sovereign Node Identity and Ed25519 Cryptographic Management (Plan 23A)
//
// Invariant: The Ed25519 private seed is strictly secluded in ~/.kervan/mesh_identity.json
// (file mode 0600) and memory buffers inside the core daemon. It is NEVER exposed to LLM
// context windows, prompt templates, or telemetry streams.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::rand_core::UnwrapErr;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use getrandom::SysRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
use std::path::Path;

/// URN prefix for all Kervan mesh nodes — single-sourced in the brand module.
pub use crate::brand::NODE_URN_PREFIX;

/// Sovereign node identity rooted in an Ed25519 keypair.
#[derive(Clone, Serialize, Deserialize)]
pub struct NodeIdentity {
    /// 64-character lowercase hex representation of the 32-byte Ed25519 public key.
    pub node_id: String,
    /// Canonical URN: `urn:kervan:node:<node_id>`.
    pub node_urn: String,
    /// Human-readable node alias (e.g., "macbook-air", "gpu-worker-01").
    pub alias: String,
    /// Standard base64 representation of the Ed25519 public key for exchange.
    pub public_key_base64: String,
    /// Unix timestamp in seconds when this identity was initialized.
    pub created_at: u64,
    /// Raw 32-byte Ed25519 secret seed.
    /// Invariant: skipped during serialization to guarantee LLM context seclusion.
    #[serde(skip_serializing)]
    pub secret_key_bytes: Vec<u8>,
}

impl fmt::Debug for NodeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeIdentity")
            .field("node_id", &self.node_id)
            .field("node_urn", &self.node_urn)
            .field("alias", &self.alias)
            .field("public_key_base64", &self.public_key_base64)
            .field("created_at", &self.created_at)
            .field("secret_key_bytes", &"[REDACTED_PRIVATE_KEY]")
            .finish()
    }
}

impl NodeIdentity {
    /// Generates a new random Ed25519 identity using the OS entropy source.
    pub fn generate(alias: Option<String>) -> Self {
        // ed25519-dalek 3.0 speaks rand_core 0.10, whose OsRng was removed;
        // SysRng is the same getrandom(2)-backed OS CSPRNG, UnwrapErr adapts
        // its fallible API to the panicking CryptoRng the generate() call needs.
        let signing_key = SigningKey::generate(&mut UnwrapErr(SysRng));
        Self::from_signing_key(signing_key, alias)
    }

    /// Creates an identity from a fixed 32-byte seed (for testing and determinism).
    pub fn from_seed(seed: &[u8; 32], alias: Option<String>) -> Self {
        let signing_key = SigningKey::from_bytes(seed);
        Self::from_signing_key(signing_key, alias)
    }

    fn from_signing_key(signing_key: SigningKey, alias: Option<String>) -> Self {
        let verifying_key = signing_key.verifying_key();
        let pub_bytes = verifying_key.to_bytes();
        let node_id = hex_encode(&pub_bytes);
        let node_urn = format!("{}{}", NODE_URN_PREFIX, node_id);
        let public_key_base64 = BASE64.encode(pub_bytes);
        let now = crate::utils::time::now_secs();

        let resolved_alias = alias
            .filter(|a| !a.trim().is_empty())
            .unwrap_or_else(default_alias);

        Self {
            node_id,
            node_urn,
            alias: resolved_alias,
            public_key_base64,
            created_at: now,
            secret_key_bytes: signing_key.to_bytes().to_vec(),
        }
    }

    /// Loads the node identity from `identity_file` or creates and saves a new one.
    pub fn load_or_create<P: AsRef<Path>>(
        identity_file: P,
        alias: Option<String>,
    ) -> Result<Self, std::io::Error> {
        let path = identity_file.as_ref();
        if path.exists() {
            let data = fs::read(path)?;
            let mut id = Self::parse_persisted(&data)?;
            if let Some(new_alias) = alias.filter(|a| !a.trim().is_empty()) {
                id.alias = new_alias;
            }
            Ok(id)
        } else {
            let id = Self::generate(alias);
            id.save_to(path)?;
            Ok(id)
        }
    }

    /// Parses and validates the persisted `mesh_identity.json` byte format.
    ///
    /// Shared by [`Self::load_or_create`] and legacy-state migration so that the
    /// migration only ever copies files the daemon itself could load.
    pub fn parse_persisted(data: &[u8]) -> Result<Self, std::io::Error> {
        let persisted: PersistedNodeIdentity = serde_json::from_slice(data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        if persisted.secret_key_bytes.len() != 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Invalid secret key length in identity file (must be 32 bytes)",
            ));
        }
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&persisted.secret_key_bytes);
        let mut id = Self::from_seed(&seed, Some(persisted.alias));
        id.created_at = persisted.created_at;

        // Fail-closed consistency assert: the advertised identity
        // (`node_id` / `public_key_base64`) must be derived from the same seed
        // we are about to sign with. A mismatch means the file was tampered
        // with (e.g. pubkey swapped onto a foreign seed) — the daemon would
        // otherwise sign with a key that does not match its advertised
        // public key, and every attestation/peer verification would break.
        let derived_pub = id
            .verifying_key()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?
            .to_bytes();
        let advertised_pub = BASE64
            .decode(persisted.public_key_base64.as_bytes())
            .map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("Invalid base64 in identity public_key_base64: {}", e),
                )
            })?;
        if advertised_pub != derived_pub.as_slice() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "Identity file inconsistent: public_key_base64 does not match the \
                     seed-derived key (advertised node_id={}, derived node_id={}). \
                     Refusing to load a tampered identity — regenerate mesh_identity.json.",
                    persisted.node_id, id.node_id
                ),
            ));
        }
        if !persisted.node_id.eq_ignore_ascii_case(id.node_id.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "Identity file inconsistent: node_id does not match the seed-derived \
                     key (advertised node_id={}, derived node_id={}). Refusing to load a \
                     tampered identity — regenerate mesh_identity.json.",
                    persisted.node_id, id.node_id
                ),
            ));
        }
        Ok(id)
    }

    /// Saves the identity to disk with strict permissions (0600 on Unix).
    pub fn save_to<P: AsRef<Path>>(&self, path: P) -> Result<(), std::io::Error> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let persisted = PersistedNodeIdentity {
            node_id: self.node_id.clone(),
            node_urn: self.node_urn.clone(),
            alias: self.alias.clone(),
            public_key_base64: self.public_key_base64.clone(),
            created_at: self.created_at,
            secret_key_bytes: self.secret_key_bytes.clone(),
        };

        let json = serde_json::to_vec_pretty(&persisted).map_err(std::io::Error::other)?;

        // Atomic write (#645): truncate-in-place destroyed the sovereign
        // identity on an interrupted write (crash, power loss, ENOSPC) —
        // every peer's pinned trust record and all artifact provenance died
        // with it. tmp + fsync + rename leaves either the old or the new
        // file, never a partial one. `write_atomic_private` applies 0600 at
        // the FIRST creation (adversarial review of #645): the generic
        // atomic write inherits the temp file's default mode, leaving a
        // brand-new seed world-readable until a post-hoc chmod — a crash in
        // that window would leave it permanently readable.
        crate::fs_atomic::write_atomic_private(path, &json)?;

        Ok(())
    }

    /// Returns the Ed25519 signing key.
    pub fn signing_key(&self) -> Result<SigningKey, std::io::Error> {
        if self.secret_key_bytes.len() != 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Node identity secret seed is missing or invalid",
            ));
        }
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&self.secret_key_bytes);
        Ok(SigningKey::from_bytes(&seed))
    }

    /// Returns the Ed25519 verifying (public) key.
    pub fn verifying_key(&self) -> Result<VerifyingKey, std::io::Error> {
        let signing = self.signing_key()?;
        Ok(signing.verifying_key())
    }

    /// Non-sensitive fingerprint of the ADVERTISED public key: the first 12
    /// hex chars of SHA-256 over the decoded `public_key_base64` bytes.
    /// For operator startup logs only — never logs the key or the seed itself.
    pub fn pubkey_fingerprint(&self) -> String {
        let pub_bytes = BASE64
            .decode(self.public_key_base64.as_bytes())
            .unwrap_or_default();
        let digest = Sha256::digest(&pub_bytes);
        hex_encode(&digest)[..12].to_string()
    }

    /// Signs an arbitrary message using the node's Ed25519 private key.
    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64], std::io::Error> {
        let key = self.signing_key()?;
        let signature: Signature = key.sign(message);
        Ok(signature.to_bytes())
    }

    /// Verifies a 64-byte Ed25519 signature against an expected verifying key.
    pub fn verify_signature(
        pubkey: &VerifyingKey,
        message: &[u8],
        signature_bytes: &[u8; 64],
    ) -> bool {
        let signature = Signature::from_bytes(signature_bytes);
        pubkey.verify(message, &signature).is_ok()
    }

    /// Deterministically derives a 32-byte secret key for the Noise X25519 transport layer.
    pub fn derive_noise_static_secret(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"kervan:mesh:noise:static:v1:");
        hasher.update(&self.secret_key_bytes);
        let result = hasher.finalize();
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&result);
        secret
    }

    /// Deterministically derives the (secret, public) 32-byte keypair for Noise X25519 transport.
    pub fn derive_noise_static_keypair(&self) -> ([u8; 32], [u8; 32]) {
        let secret = self.derive_noise_static_secret();
        let point = curve25519_dalek::montgomery::MontgomeryPoint::mul_base_clamped(secret);
        (secret, point.to_bytes())
    }
}

/// Helper struct for serialization to `mesh_identity.json`.
#[derive(Serialize, Deserialize)]
struct PersistedNodeIdentity {
    node_id: String,
    node_urn: String,
    alias: String,
    public_key_base64: String,
    created_at: u64,
    secret_key_bytes: Vec<u8>,
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

fn default_alias() -> String {
    if let Ok(hostname) = std::env::var("HOSTNAME") {
        if !hostname.trim().is_empty() {
            return hostname.trim().to_string();
        }
    }
    "kervan-node".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_identity_generation_and_seclusion() {
        let id = NodeIdentity::generate(Some("test-worker".to_string()));
        assert_eq!(id.alias, "test-worker");
        assert!(id.node_urn.starts_with(NODE_URN_PREFIX));
        assert_eq!(id.node_id.len(), 64);
        assert_eq!(id.secret_key_bytes.len(), 32);

        // Seclusion test: serializing NodeIdentity must never leak secret_key_bytes
        let json = serde_json::to_string(&id).expect("Serialize identity");
        assert!(!json.contains("secret_key_bytes"));
        assert!(!json.contains(&hex_encode(&id.secret_key_bytes)));

        // Debug formatting seclusion test
        let debug_str = format!("{:?}", id);
        assert!(debug_str.contains("[REDACTED_PRIVATE_KEY]"));
    }

    #[test]
    fn test_signing_and_verification() {
        let id = NodeIdentity::generate(Some("signer-node".to_string()));
        let message = b"critical remote tool execution payload";
        let sig = id.sign(message).expect("Sign message");
        let vk = id.verifying_key().expect("Verifying key");

        assert!(NodeIdentity::verify_signature(&vk, message, &sig));
        assert!(!NodeIdentity::verify_signature(&vk, b"tampered", &sig));
    }

    #[test]
    fn test_persistence_roundtrip() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_identity.json");

        let id1 =
            NodeIdentity::load_or_create(&path, Some("persisted-box".to_string())).expect("Create");
        assert_eq!(id1.alias, "persisted-box");

        let id2 = NodeIdentity::load_or_create(&path, None).expect("Load");
        assert_eq!(id1.node_id, id2.node_id);
        assert_eq!(id1.node_urn, id2.node_urn);
        assert_eq!(id1.secret_key_bytes, id2.secret_key_bytes);
    }

    #[test]
    fn test_parse_persisted_rejects_tampered_pubkey() {
        // Fail-closed: a persisted identity whose advertised public key /
        // node_id does not derive from the seed must be rejected, never
        // silently signed with the seed while advertising a foreign key.
        let id = NodeIdentity::from_seed(&[7u8; 32], Some("honest-node".to_string()));
        let mut persisted: serde_json::Value = serde_json::to_value(PersistedNodeIdentity {
            node_id: id.node_id.clone(),
            node_urn: id.node_urn.clone(),
            alias: id.alias.clone(),
            public_key_base64: id.public_key_base64.clone(),
            created_at: id.created_at,
            secret_key_bytes: id.secret_key_bytes.clone(),
        })
        .expect("serialize persisted identity");

        // Swap in a foreign public key (different seed → different pubkey).
        let foreign = NodeIdentity::from_seed(&[9u8; 32], None);
        persisted["public_key_base64"] =
            serde_json::Value::String(foreign.public_key_base64.clone());
        let tampered = serde_json::to_vec(&persisted).expect("serialize tampered");
        let err =
            NodeIdentity::parse_persisted(&tampered).expect_err("tampered pubkey must fail closed");
        assert!(err.to_string().contains("inconsistent"));

        // Tampered node_id (hex form) must also be rejected.
        let mut persisted2: serde_json::Value = serde_json::to_value(PersistedNodeIdentity {
            node_id: id.node_id.clone(),
            node_urn: id.node_urn.clone(),
            alias: id.alias.clone(),
            public_key_base64: id.public_key_base64.clone(),
            created_at: id.created_at,
            secret_key_bytes: id.secret_key_bytes.clone(),
        })
        .expect("serialize persisted identity");
        persisted2["node_id"] = serde_json::Value::String(foreign.node_id.clone());
        let tampered2 = serde_json::to_vec(&persisted2).expect("serialize tampered node_id");
        assert!(NodeIdentity::parse_persisted(&tampered2).is_err());

        // Honest (self-consistent) files still load.
        let honest = serde_json::to_vec(
            &serde_json::to_value(PersistedNodeIdentity {
                node_id: id.node_id.clone(),
                node_urn: id.node_urn.clone(),
                alias: id.alias.clone(),
                public_key_base64: id.public_key_base64.clone(),
                created_at: id.created_at,
                secret_key_bytes: id.secret_key_bytes.clone(),
            })
            .expect("serialize honest"),
        )
        .expect("serialize honest bytes");
        assert!(NodeIdentity::parse_persisted(&honest).is_ok());
    }

    #[test]
    fn test_pubkey_fingerprint_shape_and_determinism() {
        let id = NodeIdentity::from_seed(&[5u8; 32], Some("fp-node".to_string()));
        let fp = id.pubkey_fingerprint();
        assert_eq!(fp.len(), 12);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
        // Deterministic for the same identity, distinct across identities.
        assert_eq!(fp, id.pubkey_fingerprint());
        let other = NodeIdentity::from_seed(&[6u8; 32], None);
        assert_ne!(fp, other.pubkey_fingerprint());
    }

    /// Regression (#645): the identity file is written atomically — a
    /// save either fully replaces the file or leaves it untouched, never a
    /// truncated/partial seed — and stays 0600 on Unix.
    #[test]
    fn identity_save_is_atomic_and_private() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("nested").join("mesh_identity.json");

        let loaded = |p: &std::path::Path| {
            NodeIdentity::parse_persisted(&std::fs::read(p).unwrap()).unwrap()
        };

        let first = NodeIdentity::from_seed(&[42u8; 32], Some("first-node".to_string()));
        first.save_to(&path).unwrap();
        assert_eq!(loaded(&path).node_id, first.node_id);

        // Replace with a second identity: readers see either the old or
        // the new complete file, never a partial write.
        let second = NodeIdentity::from_seed(&[43u8; 32], Some("second-node".to_string()));
        second.save_to(&path).unwrap();
        let reloaded = loaded(&path);
        assert_eq!(reloaded.node_id, second.node_id);
        assert_ne!(reloaded.node_id, first.node_id);

        // A failed save must leave the previous file untouched: a
        // non-directory parent fails before anything is written, and no
        // replacement identity is silently generated.
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        let blocked = blocker.join("mesh_identity.json");
        assert!(second.save_to(&blocked).is_err());
        assert_eq!(loaded(&path).node_id, second.node_id);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "secret seed stays 0600");
        }
    }
}
