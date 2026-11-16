// Cryptographic Call Attestation for Remote Tool Executions (Plan 23A)
//
// Invariant: Non-repudiation and anti-spoofing. Remote tool executions and results
// are cryptographically signed using the executing node's private Ed25519 key.
// Calling nodes verify this against the remote peer's pinned public key.

use super::identity::NodeIdentity;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Maximum allowed clock drift between nodes when verifying timestamps (5 minutes).
pub const DEFAULT_MAX_CLOCK_SKEW_SECS: u64 = 300;

#[derive(Error, Debug, PartialEq, Eq)]
pub enum AttestationError {
    #[error("Attestation payload hash mismatch (expected {expected}, calculated {calculated})")]
    PayloadHashMismatch {
        expected: String,
        calculated: String,
    },
    #[error("Cryptographic signature verification failed for node '{node_urn}'")]
    InvalidSignature { node_urn: String },
    #[error(
        "Attestation timestamp drift exceeded ceiling (delta: {delta_secs}s, allowed: {max_secs}s)"
    )]
    ClockSkewExceeded { delta_secs: u64, max_secs: u64 },
    #[error("Invalid base64 signature format: {0}")]
    MalformedSignature(String),
    #[error(
        "Attestation executor mismatch: envelope claims node '{actual}', but the pinned peer is '{expected}'"
    )]
    ExecutingNodeMismatch { expected: String, actual: String },
    #[error("Internal signing error: {0}")]
    SigningFailed(String),
}

/// Cryptographic envelope proving authenticity and integrity of remote tool invocations.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolAttestationEnvelope {
    pub call_id: String,
    pub executing_node_urn: String,
    pub payload_hash_sha256: String,
    pub timestamp: u64,
    pub signature_base64: String,
}

impl ToolAttestationEnvelope {
    /// Creates a signed attestation envelope over an arbitrary byte payload.
    pub fn sign(
        call_id: &str,
        identity: &NodeIdentity,
        payload: &[u8],
    ) -> Result<Self, AttestationError> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let payload_hash_sha256 = hash_payload_sha256(payload);
        let canonical_str =
            canonical_representation(call_id, &identity.node_urn, &payload_hash_sha256, timestamp);

        let sig_bytes = identity
            .sign(canonical_str.as_bytes())
            .map_err(|e| AttestationError::SigningFailed(e.to_string()))?;

        Ok(Self {
            call_id: call_id.to_string(),
            executing_node_urn: identity.node_urn.clone(),
            payload_hash_sha256,
            timestamp,
            signature_base64: BASE64.encode(sig_bytes),
        })
    }

    /// Verifies the envelope's cryptographic signature, payload integrity,
    /// executor binding, and timestamp.
    ///
    /// `expected_node_urn` is the pinned peer URN the caller believes it is
    /// talking to: an envelope whose `executing_node_urn` names any other node
    /// is rejected before signature checks, so a worker cannot mislabel who
    /// executed inside its own signed envelope (attribution drift).
    ///
    /// `max_clock_skew` bounds the accepted timestamp drift. `Some(0)` means
    /// **no skew allowed**: any timestamp difference from local wall-clock time
    /// is rejected (not "no check"). `None` falls back to
    /// [`DEFAULT_MAX_CLOCK_SKEW_SECS`].
    pub fn verify(
        &self,
        verifying_key: &VerifyingKey,
        payload: &[u8],
        expected_node_urn: &str,
        max_clock_skew: Option<u64>,
    ) -> Result<(), AttestationError> {
        // 0. Executor binding: the signed URN must name the pinned peer.
        if self.executing_node_urn != expected_node_urn {
            return Err(AttestationError::ExecutingNodeMismatch {
                expected: expected_node_urn.to_string(),
                actual: self.executing_node_urn.clone(),
            });
        }

        // 1. Verify payload content hash
        let calculated_hash = hash_payload_sha256(payload);
        if calculated_hash != self.payload_hash_sha256 {
            return Err(AttestationError::PayloadHashMismatch {
                expected: self.payload_hash_sha256.clone(),
                calculated: calculated_hash,
            });
        }

        // 2. Verify clock skew. `Some(0)` deliberately rejects any difference.
        let max_skew = max_clock_skew.unwrap_or(DEFAULT_MAX_CLOCK_SKEW_SECS);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let delta = now.abs_diff(self.timestamp);
        if delta > max_skew {
            return Err(AttestationError::ClockSkewExceeded {
                delta_secs: delta,
                max_secs: max_skew,
            });
        }

        // 3. Verify Ed25519 signature over canonical string
        let sig_bytes = BASE64
            .decode(&self.signature_base64)
            .map_err(|e| AttestationError::MalformedSignature(e.to_string()))?;

        if sig_bytes.len() != 64 {
            return Err(AttestationError::MalformedSignature(
                "Signature must be exactly 64 bytes".to_string(),
            ));
        }

        let mut sig_arr = [0u8; 64];
        sig_arr.copy_from_slice(&sig_bytes);
        let signature = Signature::from_bytes(&sig_arr);

        let canonical_str = canonical_representation(
            &self.call_id,
            &self.executing_node_urn,
            &self.payload_hash_sha256,
            self.timestamp,
        );

        verifying_key
            .verify(canonical_str.as_bytes(), &signature)
            .map_err(|_| AttestationError::InvalidSignature {
                node_urn: self.executing_node_urn.clone(),
            })?;

        Ok(())
    }
}

fn canonical_representation(call_id: &str, urn: &str, hash: &str, timestamp: u64) -> String {
    format!("{}:{}:{}:{}", call_id, urn, hash, timestamp)
}

fn hash_payload_sha256(payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    let result = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in result {
        use std::fmt::Write;
        let _ = write!(s, "{:02x}", b);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sign_and_verify_success() {
        let id = NodeIdentity::generate(Some("gpu-node".to_string()));
        let payload = br#"{"tool":"bash","output":"ok"}"#;
        let envelope =
            ToolAttestationEnvelope::sign("call-123", &id, payload).expect("Sign envelope");

        let vk = id.verifying_key().expect("Verifying key");
        assert!(envelope.verify(&vk, payload, &id.node_urn, None).is_ok());
    }

    #[test]
    fn test_rejects_tampered_payload() {
        let id = NodeIdentity::generate(Some("gpu-node".to_string()));
        let payload = br#"{"tool":"bash","output":"ok"}"#;
        let envelope =
            ToolAttestationEnvelope::sign("call-123", &id, payload).expect("Sign envelope");

        let vk = id.verifying_key().expect("Verifying key");
        let tampered = br#"{"tool":"bash","output":"malicious"}"#;
        let res = envelope.verify(&vk, tampered, &id.node_urn, None);
        assert!(matches!(
            res,
            Err(AttestationError::PayloadHashMismatch { .. })
        ));
    }

    #[test]
    fn test_rejects_wrong_key() {
        let id1 = NodeIdentity::generate(Some("node-1".to_string()));
        let id2 = NodeIdentity::generate(Some("node-2".to_string()));
        let payload = b"legit output";
        let envelope =
            ToolAttestationEnvelope::sign("call-123", &id1, payload).expect("Sign envelope");

        let vk2 = id2.verifying_key().expect("Verifying key");
        let res = envelope.verify(&vk2, payload, &id1.node_urn, None);
        assert!(matches!(
            res,
            Err(AttestationError::InvalidSignature { .. })
        ));
    }

    /// Issue #413: the signed `executing_node_urn` must bind to the expected
    /// (pinned) peer URN — a worker mislabeling who executed in its own signed
    /// envelope is rejected even though the signature itself would verify.
    #[test]
    fn test_rejects_mismatched_executing_node_urn() {
        let id = NodeIdentity::generate(Some("actual-worker".to_string()));
        let pinned = NodeIdentity::generate(Some("pinned-peer".to_string()));
        let payload = b"legit output";
        let envelope =
            ToolAttestationEnvelope::sign("call-123", &id, payload).expect("Sign envelope");

        let vk = pinned.verifying_key().expect("Verifying key");
        let res = envelope.verify(&vk, payload, &pinned.node_urn, None);
        assert!(matches!(
            res,
            Err(AttestationError::ExecutingNodeMismatch { .. })
        ));
    }

    /// Issue #413: `Some(0)` means "no skew allowed" — a one-second timestamp
    /// difference is rejected, not silently ignored.
    #[test]
    fn test_zero_clock_skew_rejects_any_drift() {
        let id = NodeIdentity::generate(Some("gpu-node".to_string()));
        let payload = b"legit output";
        let mut envelope =
            ToolAttestationEnvelope::sign("call-123", &id, payload).expect("Sign envelope");

        let vk = id.verifying_key().expect("Verifying key");
        envelope.timestamp = envelope.timestamp.saturating_sub(1);
        let res = envelope.verify(&vk, payload, &id.node_urn, Some(0));
        assert!(matches!(
            res,
            Err(AttestationError::ClockSkewExceeded {
                delta_secs: 1,
                max_secs: 0
            })
        ));

        // Same instant still passes under the zero window.
        envelope.timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        assert!(envelope.verify(&vk, payload, &id.node_urn, Some(0)).is_ok());
    }
}
