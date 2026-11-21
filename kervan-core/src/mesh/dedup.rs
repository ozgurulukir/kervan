// Bounded Anti-Echo Deduplication Ring Buffer (Plan 23C)
//
// Invariant: In multi-host mesh topologies, events may arrive over multiple paths.
// This in-memory LRU ring buffer drops previously seen (origin_node, seq) tuples,
// preventing duplicate execution and broadcast storms without unbounded memory growth.

use super::mailbox::DEFAULT_MAILBOX_TTL_SECS;
use std::collections::{HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default capacity for deduplication cache (4,096 items).
pub const DEFAULT_DEDUP_CAPACITY: usize = 4096;

/// Bounded LRU cache of recently processed mesh event coordinates.
///
/// Eviction is TTL-aware before it is count-aware (issue #569), mirroring the
/// mailbox id set: an entry older than the longest event validity window is
/// purged before capacity pressure can evict it, so a coordinate cannot be
/// replayed as fresh while its window is still open. Capacity is the backstop.
#[derive(Debug, Clone)]
pub struct DedupRingBuffer {
    seen_events: HashSet<(String, u64)>,
    /// (origin_node, seq, inserted_at), oldest first.
    order: VecDeque<(String, u64, u64)>,
    capacity: usize,
    ttl_secs: u64,
}

impl Default for DedupRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_DEDUP_CAPACITY)
    }
}

impl DedupRingBuffer {
    /// Creates a ring buffer with the given capacity and the longest event
    /// validity window as its retention TTL.
    pub fn new(capacity: usize) -> Self {
        Self::with_ttl(capacity, DEFAULT_MAILBOX_TTL_SECS)
    }

    /// Creates a ring buffer with an explicit TTL (test/ops seam).
    pub fn with_ttl(capacity: usize, ttl_secs: u64) -> Self {
        let cap = capacity.max(16);
        Self {
            seen_events: HashSet::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            capacity: cap,
            ttl_secs,
        }
    }

    /// Checks if the event coordinate (origin_node, seq) is fresh, recording
    /// it at wall-clock now.
    pub fn check_and_record(&mut self, origin_node: &str, seq: u64) -> bool {
        self.check_and_record_at(origin_node, seq, now_secs())
    }

    /// Checks if the event coordinate is fresh at time `now`. Returns `true`
    /// if fresh (recorded), `false` if already seen inside its validity window.
    pub fn check_and_record_at(&mut self, origin_node: &str, seq: u64, now: u64) -> bool {
        let key = (origin_node.to_string(), seq);
        // Purge first: an entry older than the validity window is no longer a
        // duplicate, and checking the set before expiry would suppress a
        // legitimate replay of the same coordinate (issue #569).
        self.purge_expired(now);
        if self.seen_events.contains(&key) {
            return false;
        }

        if self.order.len() >= self.capacity {
            if let Some((origin, s, _)) = self.order.pop_front() {
                self.seen_events.remove(&(origin, s));
            }
        }

        self.order.push_back((key.0.clone(), key.1, now));
        self.seen_events.insert(key);
        true
    }

    /// Drops coordinates whose recorded time is older than the retention TTL.
    fn purge_expired(&mut self, now: u64) {
        while let Some((origin, seq, inserted_at)) = self.order.front() {
            if now.saturating_sub(*inserted_at) < self.ttl_secs {
                break;
            }
            self.seen_events.remove(&(origin.clone(), *seq));
            self.order.pop_front();
        }
    }

    /// Current count of tracked event coordinates.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Returns true if no events are currently tracked.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Returns the maximum capacity of the ring buffer.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clears all tracked history.
    pub fn clear(&mut self) {
        self.seen_events.clear();
        self.order.clear();
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dedup_fresh_and_duplicate_events() {
        let mut dedup = DedupRingBuffer::new(32);
        assert!(dedup.is_empty());

        // First appearance is fresh
        assert!(dedup.check_and_record("urn:kervan:node:node-a", 1));
        assert_eq!(dedup.len(), 1);

        // Immediate duplicate from same node is dropped
        assert!(!dedup.check_and_record("urn:kervan:node:node-a", 1));
        assert_eq!(dedup.len(), 1);

        // Same sequence from different node is fresh
        assert!(dedup.check_and_record("urn:kervan:node:node-b", 1));
        assert_eq!(dedup.len(), 2);

        // Different sequence from same node is fresh
        assert!(dedup.check_and_record("urn:kervan:node:node-a", 2));
        assert_eq!(dedup.len(), 3);
    }

    #[test]
    fn test_dedup_capacity_eviction() {
        let mut dedup = DedupRingBuffer::new(16); // Minimum capacity is 16
        assert_eq!(dedup.capacity(), 16);

        // Fill capacity
        for seq in 1..=16 {
            assert!(dedup.check_and_record("urn:kervan:node:worker", seq));
        }
        assert_eq!(dedup.len(), 16);

        // Inserting 17th item evicts seq 1
        assert!(dedup.check_and_record("urn:kervan:node:worker", 17));
        assert_eq!(dedup.len(), 16);

        // Seq 1 can now be recorded again because it was evicted from ring buffer
        assert!(dedup.check_and_record("urn:kervan:node:worker", 1));

        // But seq 17 is still present
        assert!(!dedup.check_and_record("urn:kervan:node:worker", 17));
    }

    /// Issue #569: a coordinate that has outlived the TTL is fresh again even
    /// when no other insert has run in between to trigger the purge.
    #[test]
    fn test_expired_coordinate_is_fresh_without_another_insert() {
        let mut dedup = DedupRingBuffer::with_ttl(16, 10);
        let t0 = 1_000u64;
        assert!(dedup.check_and_record_at("urn:kervan:node:worker", 7, t0));
        assert!(!dedup.check_and_record_at("urn:kervan:node:worker", 7, t0 + 9));
        assert!(
            dedup.check_and_record_at("urn:kervan:node:worker", 7, t0 + 10),
            "an expired coordinate must be treated as fresh on replay"
        );
    }

    /// Issue #569: expiry is age-based, not just count-based. A coordinate
    /// reappearing after the validity window is fresh again, and TTL purge
    /// runs BEFORE capacity eviction so a full-but-expired ring drains.
    #[test]
    fn test_dedup_ttl_eviction_precedes_capacity() {
        let ttl = 100u64;
        let mut dedup = DedupRingBuffer::with_ttl(16, ttl);
        let t0 = 1_000_000u64;

        // Fill the ring at t0.
        for seq in 1..=16 {
            assert!(dedup.check_and_record_at("urn:kervan:node:worker", seq, t0));
        }
        assert_eq!(dedup.len(), 16);

        // A duplicate inside the window is still suppressed.
        assert!(!dedup.check_and_record_at("urn:kervan:node:worker", 1, t0 + ttl - 1));

        // At t0+ttl every entry is expired: the next insert purges all of them
        // before considering capacity, so the ring holds exactly one entry.
        assert!(dedup.check_and_record_at("urn:kervan:node:worker", 17, t0 + ttl));
        assert_eq!(
            dedup.len(),
            1,
            "TTL purge must run before capacity eviction"
        );

        // The previously-seen coordinate is fresh again after expiry.
        assert!(dedup.check_and_record_at("urn:kervan:node:worker", 1, t0 + ttl));
    }
}
