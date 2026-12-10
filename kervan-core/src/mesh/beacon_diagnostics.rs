// Discovery beacon failure classification & bounded per-alias counters (#914).
// Invariant: verification NEVER relaxes fail-closed rejection; failed beacons
// are only classified and counted so operators can tell skew/format drift from forgery.

use super::beacon::{
    canonical_beacon_msg, hex_decode, DiscoveryBeaconPayload, BEACON_MAX_SKEW_SECS,
};
use crate::utils::time::now_secs;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Active discovery beacon wire protocol version (#914).
pub const BEACON_WIRE_PROTO: u8 = 3;

/// Bound on distinct rejection counter buckets retained in memory so flood
/// beacons with random aliases cannot grow daemon state unboundedly.
pub const MAX_BEACON_REJECTION_RECORDS: usize = 64;

const MAX_ALIAS_CHARS: usize = 64;
const FINGERPRINT_HEX_LEN: usize = 12;

/// Structured reason a discovery beacon was rejected (fail-closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BeaconRejectionReason {
    Skew,
    Parse,
    Format,
    Signature,
}

impl BeaconRejectionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skew => "skew",
            Self::Parse => "parse",
            Self::Format => "format",
            Self::Signature => "signature",
        }
    }
}

impl std::fmt::Display for BeaconRejectionReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Public diagnostic detail attached to a rejected discovery beacon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeaconRejectionError {
    pub reason: BeaconRejectionReason,
    pub detail: String,
    pub io_kind: io::ErrorKind,
}

impl BeaconRejectionError {
    pub fn into_io_error(self) -> io::Error {
        io::Error::new(self.io_kind, self.detail)
    }
}

/// Per-(alias, fingerprint, reason) rejection summary surfaced in `mesh status` / `mesh scan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeaconRejectionSummary {
    pub alias: String,
    pub fingerprint: String,
    pub reason: BeaconRejectionReason,
    pub detail: String,
    pub count: u64,
    pub last_seen_at: u64,
}

type BeaconRejectionKey = (String, String, BeaconRejectionReason);
type BeaconRejectionMap = HashMap<BeaconRejectionKey, BeaconRejectionSummary>;

/// Bounded in-memory counter table for rejected discovery beacons.
#[derive(Clone, Default)]
pub struct BeaconRejectionTracker {
    entries: Arc<RwLock<BeaconRejectionMap>>,
}

impl BeaconRejectionTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn record(
        &self,
        alias: &str,
        node_id: &str,
        reason: BeaconRejectionReason,
        detail: String,
    ) {
        self.record_at(alias, node_id, reason, detail, now_secs())
            .await
    }

    /// Clock seam (#989): `record` with an explicit timestamp (crate-private
    /// so fake timestamps cannot enter through the public surface).
    pub(crate) async fn record_at(
        &self,
        alias: &str,
        node_id: &str,
        reason: BeaconRejectionReason,
        detail: String,
        now: u64,
    ) {
        let detail = sanitize_detail(detail); // scrub at record (#989)
        let clean_alias = sanitize_alias(alias);
        let fp = public_fingerprint(node_id);
        let key = (clean_alias.clone(), fp.clone(), reason);

        let mut map = self.entries.write().await;
        if let Some(entry) = map.get_mut(&key) {
            entry.count = entry.count.saturating_add(1);
            entry.detail = detail;
            entry.last_seen_at = now;
            return;
        }
        if map.len() >= MAX_BEACON_REJECTION_RECORDS {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.last_seen_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(
            key,
            BeaconRejectionSummary {
                alias: clean_alias,
                fingerprint: fp,
                reason,
                detail,
                count: 1,
                last_seen_at: now,
            },
        );
    }

    pub async fn list(&self) -> Vec<BeaconRejectionSummary> {
        let map = self.entries.read().await;
        let mut items: Vec<BeaconRejectionSummary> = map.values().cloned().collect();
        items.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| a.alias.cmp(&b.alias))
        });
        items
    }
}

pub fn sanitize_alias(alias: &str) -> String {
    let cleaned: String = alias.trim().chars().filter(|c| !c.is_control()).collect();
    if cleaned.is_empty() {
        return "unknown-node".to_string();
    }
    cleaned.chars().take(MAX_ALIAS_CHARS).collect()
}

pub(super) fn sanitize_detail(detail: String) -> String {
    detail.chars().filter(|c| !c.is_control()).collect()
}

pub fn public_fingerprint(node_id: &str) -> String {
    let clean: String = node_id.trim().chars().filter(|c| !c.is_control()).collect();
    if clean.is_empty() {
        return "unknown".to_string();
    }
    clean.chars().take(FINGERPRINT_HEX_LEN).collect()
}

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
