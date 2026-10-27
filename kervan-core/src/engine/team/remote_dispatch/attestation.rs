// Pinned Ed25519 verifying-key resolution for a remote dispatch target.
// The registry's pinned key wins; the peer's node_id (64 hex chars = the
// raw public key) is the offline fallback so first-contact dispatches can
// still verify attestation without a registry round-trip.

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
    // 1. Try resolving from active peer registry first
    if let Some(reg_lock) = registry {
        let reg = reg_lock.read().await;
        if let Some(p) = reg
            .find_peer(&peer.node_urn)
            .or_else(|| reg.find_peer(&peer.alias))
        {
            if let Ok(key_bytes) = BASE64.decode(&p.public_key_base64) {
                if let Ok(arr) = key_bytes.as_slice().try_into() {
                    if let Ok(vk) = VerifyingKey::from_bytes(arr) {
                        return Ok(vk);
                    }
                }
            }
        }
    }

    // 2. Fall back to hex-decoded node_id (64 hex characters = 32 bytes public key)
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
