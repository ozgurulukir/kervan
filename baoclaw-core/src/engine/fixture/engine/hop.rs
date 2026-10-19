//! Chain-scoped hop breaker bounding fixture→fixture loops.

use chrono::{DateTime, Utc};

/// Soft cap on tracked chains before TTL eviction kicks in.
pub(super) const CHAIN_MAP_SOFT_CAP: usize = 1024;
/// Chains untouched for this long are evictable (seconds).
const CHAIN_TTL_SECS: i64 = 3600;

/// Cycle breaker for fixture→fixture hop chains. Visits are keyed by chain
/// id: fresh chains start at one visit (a run is not recursion), and only
/// re-entries under the same chain accumulate toward the firing fixture's
/// `budget.max_hops`. When the count exceeds `max_hops`, [`HopTracker::allow`]
/// returns `false` and the engine declines to fire instead of recursing.
#[derive(Default)]
pub struct HopTracker {
    pub(super) chains: std::collections::HashMap<String, ChainVisit>,
}

pub(super) struct ChainVisit {
    visits: u8,
    last_seen: DateTime<Utc>,
}

impl HopTracker {
    /// Record one visit for `chain`; `true` while the chain's running count
    /// is within `max_hops`, `false` once the breaker has tripped.
    ///
    /// Chains idle past [`CHAIN_TTL_SECS`] are evicted once the map passes
    /// [`CHAIN_MAP_SOFT_CAP`], so per-fire fresh chain ids cannot grow the
    /// map without bound.
    pub fn allow(&mut self, chain: &str, max_hops: u8, now: DateTime<Utc>) -> bool {
        if self.chains.len() >= CHAIN_MAP_SOFT_CAP {
            self.chains.retain(|_, v| {
                now.signed_duration_since(v.last_seen).num_seconds() < CHAIN_TTL_SECS
            });
        }
        let entry = self.chains.entry(chain.to_string()).or_insert(ChainVisit {
            visits: 0,
            last_seen: now,
        });
        entry.visits = entry.visits.saturating_add(1);
        entry.last_seen = now;
        entry.visits <= max_hops
    }

    #[cfg(test)]
    pub(super) fn visits(&self, chain: &str) -> u8 {
        self.chains.get(chain).map(|v| v.visits).unwrap_or(0)
    }
}
