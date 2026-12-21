//! Throttled, sanitized journal lines for repeated gateway refusals.
//!
//! Ported from `gateways/web/src/rejectionLog.ts`. Repeated denials collapse
//! into one warning plus a `(suppressed N)` rollup, so a retry storm cannot
//! flood the journal (#1200). Keys are client-supplied, so both the value
//! length and the number of keys are bounded.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Client-supplied text rendered into a log line: printable ASCII only,
/// bounded, so a request cannot forge journal lines or feed escape sequences
/// to a terminal.
pub fn loggable(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii() && ch.is_ascii_graphic() || *ch == ' ')
        .take(limit)
        .collect()
}

#[derive(Clone, Copy)]
struct Entry {
    at: u64,
    suppressed: u64,
}

/// One keyed, throttled refusal journal shared by the HTTP, entry-document
/// and static-file surfaces.
pub struct RejectionLog {
    state: Mutex<State>,
    warn: Arc<dyn Fn(&str) + Send + Sync>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    window_ms: u64,
    max_keys: usize,
}

struct State {
    seen: HashMap<String, Entry>,
    overflow: Option<Entry>,
}

impl RejectionLog {
    pub fn new(warn: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self::with_clock(Arc::new(warn), Arc::new(now_ms), 60_000, 64)
    }

    /// Hermetic seam: the clock, window and key cap are injected so tests can
    /// prove the rollup schedule without sleeping or touching wall time.
    pub fn with_clock(
        warn: Arc<dyn Fn(&str) + Send + Sync>,
        now: Arc<dyn Fn() -> u64 + Send + Sync>,
        window_ms: u64,
        max_keys: usize,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                seen: HashMap::new(),
                overflow: None,
            }),
            warn,
            now,
            window_ms,
            max_keys,
        }
    }

    /// A clock that moved backwards (an NTP step) counts as expired: a
    /// duplicate line is harmless, a silenced key hides the storm.
    fn still_fresh(&self, at: u64, since: u64) -> bool {
        at >= since && at - since < self.window_ms
    }

    /// Record one refusal of `key`. Emits at most one line per key per window;
    /// repeats are counted and folded into the next line for that key.
    pub fn log(&self, key: &str, message: &str) {
        let at = (self.now)();
        let mut lines = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let fresh = state
                .seen
                .get(key)
                .is_some_and(|entry| self.still_fresh(at, entry.at));
            if fresh {
                let entry = state.seen.get_mut(key).expect("checked above");
                entry.suppressed += 1;
            } else {
                self.rotate(&mut state, at, key, message, &mut lines);
            }
        }
        for line in lines {
            (self.warn)(&line);
        }
    }

    fn rotate(
        &self,
        state: &mut State,
        at: u64,
        key: &str,
        message: &str,
        lines: &mut Vec<String>,
    ) {
        if let Some(overflow) = state.overflow.take() {
            if self.still_fresh(at, overflow.at) {
                state.overflow = Some(overflow);
            } else if overflow.suppressed > 0 {
                lines.push(format!(
                    "[web-auth] distinct-value rollup (suppressed {})",
                    overflow.suppressed
                ));
            }
        }
        let previous = state.seen.remove(key);
        if previous.is_none() {
            state.seen.retain(|_, entry| self.still_fresh(at, entry.at));
            if state.seen.len() >= self.max_keys {
                self.log_overflow(state, at, lines);
                return;
            }
        }
        let suppressed = previous.map_or(0, |entry| entry.suppressed);
        state
            .seen
            .insert(key.to_owned(), Entry { at, suppressed: 0 });
        let tail = if suppressed > 0 {
            format!(" (suppressed {suppressed})")
        } else {
            String::new()
        };
        lines.push(format!("{} ({}){}", message, loggable(key, 80), tail));
    }

    fn log_overflow(&self, state: &mut State, at: u64, lines: &mut Vec<String>) {
        if let Some(overflow) = state
            .overflow
            .as_mut()
            .filter(|entry| self.still_fresh(at, entry.at))
        {
            overflow.suppressed += 1;
            return;
        }
        let suppressed = state.overflow.map_or(0, |entry| entry.suppressed);
        state.overflow = Some(Entry { at, suppressed: 0 });
        let tail = if suppressed > 0 {
            format!(" (suppressed {suppressed})")
        } else {
            String::new()
        };
        lines.push(format!(
            "[web-auth] refusing more than {} distinct values; per-value detail is rolled up into this line (long-run {}/min){}",
            self.max_keys,
            self.max_keys + 1,
            tail
        ));
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
#[path = "rejection_log_tests.rs"]
mod tests;
