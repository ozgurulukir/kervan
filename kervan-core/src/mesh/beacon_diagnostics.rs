// Discovery beacon failure classification & bounded per-alias counters (#914).
// Invariant: verification NEVER relaxes fail-closed rejection; failed beacons
// are only classified and counted so operators can tell skew/format drift from forgery.

use super::beacon::{
    canonical_beacon_msg, hex_decode, DiscoveryBeaconPayload, BEACON_MAX_SKEW_SECS,
};
use super::identity::{hex_encode, NODE_URN_PREFIX};
use crate::utils::time::now_secs;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use std::io;

/// Active discovery beacon wire protocol version (#914).
pub const BEACON_WIRE_PROTO: u8 = 3;

// Sanitizers live in `alias_sanitize` (#1004: the bidi-aware predicate
// outgrew this file's length budget); re-exported so existing callers
// keep their import paths.
pub use super::alias_sanitize::{public_fingerprint, sanitize_alias, sanitize_detail};
#[cfg(test)]
pub(crate) use super::alias_sanitize::{FINGERPRINT_HEX_LEN, MAX_ALIAS_CHARS};
// Rejection types and the bounded tracker live in
// `beacon_rejection_tracker` (#1028); re-exported so existing callers
// keep their import paths.
pub use super::beacon_rejection_tracker::{
    BeaconRejectionError, BeaconRejectionReason, BeaconRejectionSummary, BeaconRejectionTracker,
    MAX_BEACON_REJECTION_RECORDS,
};

/// Cryptographically verifies a discovery beacon and classifies any rejection
/// cause without relaxing fail-closed validation.
pub fn verify_beacon_detailed(
    beacon: &DiscoveryBeaconPayload,
    max_skew_secs: Option<u64>,
) -> Result<VerifyingKey, BeaconRejectionError> {
    if let Some(proto) = beacon.proto {
        if proto != BEACON_WIRE_PROTO {
            return Err(BeaconRejectionError {
                reason: BeaconRejectionReason::Format,
                detail: format!(
                    "peer speaks beacon v{proto}, we require v{BEACON_WIRE_PROTO} — upgrade peer"
                ),
                io_kind: io::ErrorKind::InvalidData,
            });
        }
    }

    let skew_limit = max_skew_secs.unwrap_or(BEACON_MAX_SKEW_SECS);
    let now = now_secs();
    let delta = now.abs_diff(beacon.ts);
    if delta > skew_limit {
        let direction = if beacon.ts < now { "behind" } else { "ahead" };
        return Err(BeaconRejectionError {
            reason: BeaconRejectionReason::Skew,
            detail: format!(
                "beacon clock skew {delta}s (peer is {delta}s {direction}, max {skew_limit}s)"
            ),
            io_kind: io::ErrorKind::TimedOut,
        });
    }

    let pub_bytes = hex_decode(&beacon.node_id).map_err(|e| BeaconRejectionError {
        reason: BeaconRejectionReason::Parse,
        detail: format!("Invalid node_id hex: {e}"),
        io_kind: io::ErrorKind::InvalidData,
    })?;
    if pub_bytes.len() != 32 {
        return Err(BeaconRejectionError {
            reason: BeaconRejectionReason::Parse,
            detail: "node_id must be exactly 32 bytes (64 hex characters)".to_string(),
            io_kind: io::ErrorKind::InvalidData,
        });
    }

    // #1020: `node_urn` is unsigned peer input (mDNS TXT / UDP beacon JSON)
    // while the canonical message signs only node_id/alias/port/ts/caps, so
    // nothing else binds it to the key. Derive it from the decoded key bytes
    // exactly as the Noise handshake does (`noise.rs`): an uppercase-hex
    // `node_id` pair cannot smuggle a mismatched URN past this check. The
    // detail stays static — the presented URN is attacker-controlled and
    // must not be interpolated into a log-bound rejection string.
    let derived_urn = format!("{}{}", NODE_URN_PREFIX, hex_encode(&pub_bytes));
    if beacon.node_urn != derived_urn {
        return Err(BeaconRejectionError {
            reason: BeaconRejectionReason::Format,
            detail: "beacon node_urn does not match node_id".to_string(),
            io_kind: io::ErrorKind::InvalidData,
        });
    }

    let mut key_arr = [0u8; 32];
    key_arr.copy_from_slice(&pub_bytes);
    let vk = VerifyingKey::from_bytes(&key_arr).map_err(|e| BeaconRejectionError {
        reason: BeaconRejectionReason::Parse,
        detail: format!("Invalid Ed25519 verifying key: {e}"),
        io_kind: io::ErrorKind::InvalidData,
    })?;

    let sig_bytes = BASE64
        .decode(&beacon.sig)
        .map_err(|e| BeaconRejectionError {
            reason: BeaconRejectionReason::Parse,
            detail: format!("Malformed base64 signature: {e}"),
            io_kind: io::ErrorKind::InvalidData,
        })?;
    if sig_bytes.len() != 64 {
        return Err(BeaconRejectionError {
            reason: BeaconRejectionReason::Parse,
            detail: "Signature must be exactly 64 bytes".to_string(),
            io_kind: io::ErrorKind::InvalidData,
        });
    }

    let mut sig_arr = [0u8; 64];
    sig_arr.copy_from_slice(&sig_bytes);
    let signature = Signature::from_bytes(&sig_arr);

    let canonical_v3 = canonical_beacon_msg(
        &beacon.node_id,
        &beacon.alias,
        beacon.port,
        beacon.ts,
        &beacon.caps,
    );
    if vk.verify(canonical_v3.as_bytes(), &signature).is_ok() {
        return Ok(vk);
    }

    // Diagnostic-only: never accepts; detects a legacy pre-v3 signature.
    let v1 = format!(
        "kervan:mesh:beacon:v1:{}:{}:{}",
        beacon.node_id, beacon.port, beacon.ts
    );
    let v2 = format!(
        "kervan:mesh:beacon:v2:{}:{}:{}:{}",
        beacon.node_id, beacon.alias, beacon.port, beacon.ts
    );
    let legacy_proto = if vk.verify(v2.as_bytes(), &signature).is_ok() {
        Some("v2")
    } else if vk.verify(v1.as_bytes(), &signature).is_ok() {
        Some("v1")
    } else {
        None
    };
    if let Some(detected) = legacy_proto {
        return Err(BeaconRejectionError {
            reason: BeaconRejectionReason::Format,
            detail: format!(
                "peer speaks beacon {detected}, we require v{BEACON_WIRE_PROTO} — upgrade peer"
            ),
            io_kind: io::ErrorKind::InvalidData,
        });
    }

    Err(BeaconRejectionError {
        reason: BeaconRejectionReason::Signature,
        detail: "Cryptographic beacon signature verification failed".to_string(),
        io_kind: io::ErrorKind::PermissionDenied,
    })
}

#[cfg(test)]
#[path = "beacon_diagnostics_tests.rs"]
mod tests;
