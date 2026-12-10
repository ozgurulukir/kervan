// Bounded in-memory counters for rejected discovery beacons (#1028:
// extracted from `beacon_diagnostics`, which had reached the 300-line
// file-length cap). Verification itself stays in `beacon_diagnostics`
// and remains fail-closed; this module only classifies and counts.

use super::alias_sanitize::{public_fingerprint, sanitize_alias, sanitize_detail};
use crate::utils::time::now_secs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Bound on distinct rejection counter buckets retained in memory so flood
/// beacons with random aliases cannot grow daemon state unboundedly.
pub const MAX_BEACON_REJECTION_RECORDS: usize = 64;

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

#[cfg(test)]
#[path = "beacon_rejection_tracker_tests.rs"]
mod tests;
