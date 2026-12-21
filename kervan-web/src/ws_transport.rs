//! Outbound WebSocket hygiene: backpressure and liveness.
//!
//! Ported from `gateways/web/src/wsTransport.ts`. Two rules: refuse to queue a
//! frame past `MAX_BUFFERED_BYTES` and close visibly (1013) instead of silently
//! corrupting a transcript; and terminate sockets that stop answering pings so
//! a half-open link cannot hold one of the gateway's connection slots.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const MAX_BUFFERED_BYTES: usize = 8 * 1024 * 1024;
pub const HEARTBEAT_INTERVAL_MS: u64 = 30_000;
pub const MISSES_BEFORE_TERMINATE: u32 = 2;
pub const CLOSE_BACKPRESSURE: u16 = 1013;

/// One socket's backpressure decision. A stalled client warns once, not per
/// refused frame. The decision is pure so the send choke point and direct
/// callers share exactly one rule.
pub struct BackpressureGuard {
    max_buffered_bytes: usize,
    warned: AtomicBool,
}

impl Default for BackpressureGuard {
    fn default() -> Self {
        Self::new(MAX_BUFFERED_BYTES)
    }
}

impl BackpressureGuard {
    pub fn new(max_buffered_bytes: usize) -> Self {
        Self {
            max_buffered_bytes,
            warned: AtomicBool::new(false),
        }
    }

    /// May a frame be queued with this much already buffered?
    pub fn admit(&self, buffered: usize) -> bool {
        buffered <= self.max_buffered_bytes
    }

    /// Emit the backpressure warning at most once for this socket.
    pub fn warn_once(&self, label: &str, buffered: usize, warn: &dyn Fn(&str)) {
        if self.warned.swap(true, Ordering::SeqCst) {
            return;
        }
        let tag = if label.is_empty() {
            String::new()
        } else {
            format!("{label} ")
        };
        warn(&format!(
            "[web] {tag}backpressure: {buffered} bytes queued (limit {}) — closing {CLOSE_BACKPRESSURE}",
            self.max_buffered_bytes
        ));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SweepAction {
    Ping,
    Terminate,
}

/// Consecutive unanswered pings for one socket; any pong clears the count.
#[derive(Default)]
pub struct Heartbeat {
    strikes: AtomicU32,
}

impl Heartbeat {
    pub fn on_pong(&self) {
        self.strikes.store(0, Ordering::SeqCst);
    }

    /// Ping a socket that answered last round; terminate one that has now
    /// missed the configured number of pongs in a row.
    pub fn sweep(&self) -> SweepAction {
        let missed = self.strikes.load(Ordering::SeqCst);
        if missed >= MISSES_BEFORE_TERMINATE {
            self.strikes.store(0, Ordering::SeqCst);
            SweepAction::Terminate
        } else {
            self.strikes.fetch_add(1, Ordering::SeqCst);
            SweepAction::Ping
        }
    }
}

#[cfg(test)]
#[path = "ws_transport_tests.rs"]
mod tests;
