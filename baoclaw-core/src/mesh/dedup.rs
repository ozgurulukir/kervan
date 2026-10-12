// Bounded Anti-Echo Deduplication Ring Buffer (Plan 23C)
//
// Invariant: In multi-host mesh topologies, events may arrive over multiple paths.
// This in-memory LRU ring buffer drops previously seen (origin_node, seq) tuples,
// preventing duplicate execution and broadcast storms without unbounded memory growth.

use std::collections::{HashSet, VecDeque};

/// Default capacity for deduplication cache (4,096 items).
pub const DEFAULT_DEDUP_CAPACITY: usize = 4096;

/// Bounded LRU cache of recently processed mesh event coordinates.
#[derive(Debug, Clone)]
pub struct DedupRingBuffer {
    seen_events: HashSet<(String, u64)>,
    order: VecDeque<(String, u64)>,
    capacity: usize,
}

impl Default for DedupRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_DEDUP_CAPACITY)
    }
}

impl DedupRingBuffer {
    /// Creates a new deduplication ring buffer with the given capacity ceiling.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        Self {
            seen_events: HashSet::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    /// Checks if the event coordinate (origin_node, seq) is fresh.
    ///
    /// Returns `true` if fresh (and records it in the ring buffer).
    /// Returns `false` if already seen (indicating an echo or duplicate).
    pub fn check_and_record(&mut self, origin_node: &str, seq: u64) -> bool {
        let key = (origin_node.to_string(), seq);
        if self.seen_events.contains(&key) {
            return false;
        }

        if self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.seen_events.remove(&oldest);
            }
        }

        self.order.push_back(key.clone());
        self.seen_events.insert(key);
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dedup_fresh_and_duplicate_events() {
        let mut dedup = DedupRingBuffer::new(32);
        assert!(dedup.is_empty());

        // First appearance is fresh
        assert!(dedup.check_and_record("urn:baoclaw:node:node-a", 1));
        assert_eq!(dedup.len(), 1);

        // Immediate duplicate from same node is dropped
        assert!(!dedup.check_and_record("urn:baoclaw:node:node-a", 1));
        assert_eq!(dedup.len(), 1);

        // Same sequence from different node is fresh
        assert!(dedup.check_and_record("urn:baoclaw:node:node-b", 1));
        assert_eq!(dedup.len(), 2);

        // Different sequence from same node is fresh
        assert!(dedup.check_and_record("urn:baoclaw:node:node-a", 2));
        assert_eq!(dedup.len(), 3);
    }

    #[test]
    fn test_dedup_capacity_eviction() {
        let mut dedup = DedupRingBuffer::new(16); // Minimum capacity is 16
        assert_eq!(dedup.capacity(), 16);

        // Fill capacity
        for seq in 1..=16 {
            assert!(dedup.check_and_record("urn:baoclaw:node:worker", seq));
        }
        assert_eq!(dedup.len(), 16);

        // Inserting 17th item evicts seq 1
        assert!(dedup.check_and_record("urn:baoclaw:node:worker", 17));
        assert_eq!(dedup.len(), 16);

        // Seq 1 can now be recorded again because it was evicted from ring buffer
        assert!(dedup.check_and_record("urn:baoclaw:node:worker", 1));

        // But seq 17 is still present
        assert!(!dedup.check_and_record("urn:baoclaw:node:worker", 17));
    }
}
