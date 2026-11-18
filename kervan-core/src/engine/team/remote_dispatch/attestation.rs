// Pinned Ed25519 verifying-key resolution for a remote dispatch target.
// Resolution is strictly keyed (issue #445): the registry is queried by
// exact node id or exact node URN — no alias fallback and no hex-prefix
// match, which made results non-deterministic when two peers shared an
// alias. The peer's node_id (64 hex chars = the raw public key) remains the
// offline fallback ONLY when no pinned record exists; a pinned record whose
// stored key fails to decode fails closed instead of degrading to
// self-declared verification.

use super::PeerRegistryHandle;
use crate::engine::team::executor::TeamError;
use crate::engine::team::remote::RemoteNodeCapability;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::VerifyingKey;

fn decode_hex_32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Resolves the 32-byte Ed25519 verifying key for a target remote peer.
pub async fn resolve_peer_verifying_key(
    peer: &RemoteNodeCapability,
    registry: Option<&PeerRegistryHandle>,
) -> Result<VerifyingKey, TeamError> {
    // 1. Resolve from the active peer registry strictly by node id / URN.
    if let Some(reg_lock) = registry {
        let reg = reg_lock.read().await;
        let pinned = reg
            .get_peer(&peer.node_id)
            .or_else(|| reg.get_peer_by_urn(&peer.node_urn));
        if let Some(p) = pinned {
            // Fail closed on a corrupt pinned record (#445): silently
            // degrading to the self-declared node_id would turn attestation
            // into a no-op.
            let key_bytes = BASE64
                .decode(p.public_key_base64.as_bytes())
                .map_err(|e| corrupt_record_error(peer, &e.to_string()))?;
            let arr: [u8; 32] = key_bytes
                .as_slice()
                .try_into()
                .map_err(|_| corrupt_record_error(peer, "pinned public key is not 32 bytes"))?;
            return VerifyingKey::from_bytes(&arr)
                .map_err(|e| corrupt_record_error(peer, &e.to_string()));
        }
    }

    // 2. Absent pinned record: fall back to hex-decoded node_id
    //    (64 hex characters = 32 bytes public key).
    if let Some(arr) = decode_hex_32(&peer.node_id) {
        if let Ok(vk) = VerifyingKey::from_bytes(&arr) {
            return Ok(vk);
        }
    }

    Err(TeamError::with_agent(
        "invalid_peer_key",
        &peer.alias,
        format!(
            "Failed to resolve pinned Ed25519 public key for remote peer '{}' ({})",
            peer.alias, peer.node_urn
        ),
    ))
}

fn corrupt_record_error(peer: &RemoteNodeCapability, detail: &str) -> TeamError {
    TeamError::with_agent(
        "invalid_peer_key",
        &peer.alias,
        format!(
            "Pinned registry record for remote peer '{}' ({}) has an undecodable \
             public key: {}. Attestation fails closed — repair or re-pin the peer.",
            peer.alias, peer.node_urn, detail
        ),
    )
}
