//! Per-client auth failure throttling, ported from `gateways/web/src/authThrottle.ts`.
//!
//! One failure counter fronts every token-guess surface. A failed guess buys a
//! short exponential delay; after `lockout_after` guesses it buys a long
//! lockout. The clock is injected so tests prove the schedule without sleeping.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

pub struct AuthThrottleOptions {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub lockout_after: u32,
    pub lockout_ms: u64,
    pub capacity: usize,
}

impl Default for AuthThrottleOptions {
    fn default() -> Self {
        Self {
            base_delay_ms: 250,
            max_delay_ms: 30_000,
            lockout_after: 8,
            lockout_ms: 5 * 60_000,
            capacity: 512,
        }
    }
}

#[derive(Clone, Copy)]
struct FailureRecord {
    failures: u32,
    blocked_until: u64,
    last_seen: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThrottleDecision {
    pub allowed: bool,
    pub retry_after_ms: u64,
}

struct ThrottleState {
    records: HashMap<String, FailureRecord>,
    lru: BTreeSet<(u64, String)>,
}

pub struct AuthThrottle {
    options: AuthThrottleOptions,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    state: Mutex<ThrottleState>,
}

impl Default for AuthThrottle {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthThrottle {
    pub fn new() -> Self {
        Self::with_options(AuthThrottleOptions::default())
    }

    pub fn with_options(options: AuthThrottleOptions) -> Self {
        Self::with_clock(options, Arc::new(now_ms))
    }

    /// Hermetic seam: an injected clock and the record map keep all timing
    /// tests independent of wall time.
    pub fn with_clock(
        options: AuthThrottleOptions,
        now: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            options,
            now,
            state: Mutex::new(ThrottleState {
                records: HashMap::new(),
                lru: BTreeSet::new(),
            }),
        }
    }

    fn at(&self, at: Option<u64>) -> u64 {
        at.unwrap_or_else(|| (self.now)())
    }

    pub fn admit(&self, key: Option<&str>, at: Option<u64>) -> ThrottleDecision {
        let at = self.at(at);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.records.get(key.unwrap_or("unknown")) {
            Some(record) if at < record.blocked_until => ThrottleDecision {
                allowed: false,
                retry_after_ms: record.blocked_until - at,
            },
            _ => ThrottleDecision {
                allowed: true,
                retry_after_ms: 0,
            },
        }
    }

    pub fn record_failure(&self, key: Option<&str>, at: Option<u64>) {
        let at = self.at(at);
        let key = key.unwrap_or("unknown").to_owned();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = state.records.get(&key).copied();
        let failures = prev.map_or(0, |record| record.failures) + 1;
        let blocked_until = if failures >= self.options.lockout_after {
            at.saturating_add(self.options.lockout_ms)
        } else {
            let shift = (failures - 1).min(62);
            let delay = self
                .options
                .base_delay_ms
                .saturating_mul(1u64 << shift)
                .min(self.options.max_delay_ms);
            at.saturating_add(delay)
        };
        match prev {
            Some(old) if old.last_seen == at => {}
            Some(old) => {
                state.lru.remove(&(old.last_seen, key.clone()));
                state.lru.insert((at, key.clone()));
            }
            None => {
                state.lru.insert((at, key.clone()));
            }
        }
        state.records.insert(
            key,
            FailureRecord {
                failures,
                blocked_until,
                last_seen: at,
            },
        );
        self.trim(&mut state);
    }

    pub fn record_success(&self, key: Option<&str>) {
        let key = key.unwrap_or("unknown");
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(removed) = state.records.remove(key) {
            state.lru.remove(&(removed.last_seen, key.to_owned()));
        }
    }

    pub fn size(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .records
            .len()
    }

    /// A flood of distinct source addresses must not grow the map forever.
    /// The least recently seen client is evicted first; ties break on key.
    fn trim(&self, state: &mut ThrottleState) {
        while state.records.len() > self.options.capacity {
            let Some((_, key)) = state.lru.pop_first() else {
                break;
            };
            state.records.remove(&key);
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
#[path = "auth_throttle_tests.rs"]
mod tests;
