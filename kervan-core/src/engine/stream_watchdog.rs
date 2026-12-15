//! Slow-stream watchdog and TTFT probe for one SSE turn (#1167).
//!
//! `api_timeout_secs` stays the hard whole-body ceiling; a slow provider is
//! diagnosed by phase: `NoBytes`, `EventsWithoutToken`, and `SlowBody`. Each
//! phase warns once per stream, and the timeout path logs the phase it died in.

use std::time::{Duration, Instant};

use crate::api::protocol::ApiStreamEvent;

/// Upper bound for the no-first-token warning threshold; small timeouts use
/// the timeout itself (floored at 1s) so short test ceilings are observable.
const NO_FIRST_TOKEN_WARN_CAP_SECS: u64 = 30;
/// Upper bound for the slow-body idle warning threshold.
const SLOW_BODY_IDLE_WARN_CAP_SECS: u64 = 60;
const MIN_WARN_SECS: u64 = 1;

/// Per-stream timing: TTFT anchors to the turn's first request (so it includes
/// header latency), while the watchdog counters anchor to this attempt.
#[derive(Clone, Copy, Debug)]
pub struct StreamTiming {
    api_started_at: Instant,
    attempt_started_at: Instant,
    pub first_token_ms: Option<u64>,
    pub events_seen: u64,
}

impl StreamTiming {
    pub fn start(api_started_at: Instant) -> Self {
        Self::start_attempt(api_started_at, api_started_at)
    }

    /// Anchor watchdog thresholds to this attempt while TTFT keeps `api_started_at`.
    pub fn start_attempt(api_started_at: Instant, attempt_started_at: Instant) -> Self {
        Self {
            api_started_at,
            attempt_started_at,
            first_token_ms: None,
            events_seen: 0,
        }
    }

    /// Record one SSE event: count it (bytes are flowing) and capture TTFT on
    /// the first token-bearing event. First-token latency is never overwritten.
    pub fn record_event(&mut self, event: &ApiStreamEvent) {
        self.events_seen = self.events_seen.saturating_add(1);
        if self.first_token_ms.is_none() && event_carries_token(event) {
            self.first_token_ms = Some(self.api_started_at.elapsed().as_millis() as u64);
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.attempt_started_at.elapsed()
    }
}

/// True for the first assistant token in an SSE event: non-empty text,
/// thinking (readable or encrypted reasoning detail), tool-input JSON, or a
/// content-block start that already carries one of those payloads. Pure frame
/// metadata (`message_start`, `ping`, empty starts) never counts.
pub fn event_carries_token(event: &ApiStreamEvent) -> bool {
    match event {
        ApiStreamEvent::ContentBlockStart { content_block, .. } => {
            match content_block.get("type").and_then(|v| v.as_str()) {
                Some("text") => content_block
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| !t.is_empty()),
                Some("thinking") => content_block
                    .get("thinking")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| !t.is_empty()),
                Some("tool_use") => content_block
                    .get("input")
                    .and_then(|v| v.as_object())
                    .is_some_and(|o| !o.is_empty()),
                _ => false,
            }
        }
        ApiStreamEvent::ContentBlockDelta { delta, .. } => {
            match delta.get("type").and_then(|v| v.as_str()) {
                Some("text_delta") => delta
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| !t.is_empty()),
                Some("thinking_delta") => {
                    delta
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .is_some_and(|t| !t.is_empty())
                        || delta
                            .get("reasoning_details")
                            .and_then(|v| v.as_array())
                            .is_some_and(|a| !a.is_empty())
                }
                Some("input_json_delta") => delta
                    .get("partial_json")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| !t.is_empty()),
                _ => false,
            }
        }
        _ => false,
    }
}

/// Which phase a dragging stream is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchdogPhase {
    /// No SSE event (no byte) has arrived yet.
    NoBytes,
    /// SSE events are flowing but no assistant token has arrived yet.
    EventsWithoutToken,
    /// At least one token arrived; the body is streaming slowly.
    SlowBody,
}

impl WatchdogPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoBytes => "no_bytes",
            Self::EventsWithoutToken => "events_without_token",
            Self::SlowBody => "slow_body",
        }
    }
}

/// Phase of a stream that hit the timeout ceiling.
pub fn timeout_phase(timing: &StreamTiming) -> WatchdogPhase {
    if timing.first_token_ms.is_some() {
        WatchdogPhase::SlowBody
    } else if timing.events_seen == 0 {
        WatchdogPhase::NoBytes
    } else {
        WatchdogPhase::EventsWithoutToken
    }
}

#[derive(Clone, Copy, Debug)]
struct WatchdogThresholds {
    no_first_token: Duration,
    slow_body_idle: Duration,
}

impl WatchdogThresholds {
    fn for_timeout(timeout: Duration) -> Self {
        let cap = |cap_secs: u64| {
            timeout
                .min(Duration::from_secs(cap_secs))
                .max(Duration::from_secs(MIN_WARN_SECS))
        };
        Self {
            no_first_token: cap(NO_FIRST_TOKEN_WARN_CAP_SECS),
            slow_body_idle: cap(SLOW_BODY_IDLE_WARN_CAP_SECS),
        }
    }
}

/// Warn-once-per-phase watchdog for one SSE stream.
#[derive(Debug)]
pub struct StreamWatchdog {
    thresholds: WatchdogThresholds,
    last_event_at: Instant,
    warned_no_bytes: bool,
    warned_no_token: bool,
    warned_slow_body: bool,
}

impl StreamWatchdog {
    pub fn new(timeout: Duration, now: Instant) -> Self {
        Self {
            thresholds: WatchdogThresholds::for_timeout(timeout),
            last_event_at: now,
            warned_no_bytes: false,
            warned_no_token: false,
            warned_slow_body: false,
        }
    }

    pub fn observe_event(&mut self, now: Instant) {
        self.last_event_at = now;
    }

    pub fn idle_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_event_at)
    }

    /// Next instant the watchdog needs to be polled, if any phase can still
    /// warn on this stream.
    pub fn next_deadline(&self, timing: &StreamTiming) -> Option<Instant> {
        if timing.first_token_ms.is_some() {
            (!self.warned_slow_body).then(|| self.last_event_at + self.thresholds.slow_body_idle)
        } else if timing.events_seen == 0 {
            (!self.warned_no_bytes)
                .then(|| timing.attempt_started_at + self.thresholds.no_first_token)
        } else if !self.warned_no_token {
            Some(timing.attempt_started_at + self.thresholds.no_first_token)
        } else {
            None
        }
    }

    /// Evaluate at `now`; returns the phase to log when a threshold is newly
    /// crossed and that phase has not warned yet.
    pub fn check(&mut self, now: Instant, timing: &StreamTiming) -> Option<WatchdogPhase> {
        if timing.first_token_ms.is_some() {
            if !self.warned_slow_body && self.idle_for(now) >= self.thresholds.slow_body_idle {
                self.warned_slow_body = true;
                return Some(WatchdogPhase::SlowBody);
            }
            return None;
        }
        let elapsed = now.saturating_duration_since(timing.attempt_started_at);
        if elapsed < self.thresholds.no_first_token {
            return None;
        }
        if timing.events_seen == 0 {
            if !self.warned_no_bytes {
                self.warned_no_bytes = true;
                return Some(WatchdogPhase::NoBytes);
            }
        } else if !self.warned_no_token {
            self.warned_no_token = true;
            return Some(WatchdogPhase::EventsWithoutToken);
        }
        None
    }
}

/// Log a phase warning for a stream that has not hit the ceiling yet.
pub fn log_watchdog(
    phase: WatchdogPhase,
    timeout: Duration,
    timing: &StreamTiming,
    idle: Option<Duration>,
) {
    let elapsed_ms = timing.elapsed().as_millis() as u64;
    let events = timing.events_seen;
    let timeout_secs = timeout.as_secs();
    let idle_ms = idle.map(|d| d.as_millis() as u64).unwrap_or(0);
    match phase {
        WatchdogPhase::NoBytes => crate::log_lifecycle!(
            warn,
            "Stream watchdog [no_bytes]: no bytes yet (0 SSE events) after {}ms (timeout ceiling {}s)",
            elapsed_ms,
            timeout_secs
        ),
        WatchdogPhase::EventsWithoutToken => crate::log_lifecycle!(
            warn,
            "Stream watchdog [events_without_token]: {} SSE event(s) flowing but no assistant token after {}ms (timeout ceiling {}s)",
            events,
            elapsed_ms,
            timeout_secs
        ),
        WatchdogPhase::SlowBody => crate::log_lifecycle!(
            warn,
            "Stream watchdog [slow_body]: {} SSE event(s), last event {}ms ago, first_token_ms={:?}, elapsed {}ms (timeout ceiling {}s)",
            events,
            idle_ms,
            timing.first_token_ms,
            elapsed_ms,
            timeout_secs
        ),
    }
}

/// Log the phase a stream was in when the hard timeout ceiling fired.
pub fn log_stream_timeout(timeout: Duration, timing: &StreamTiming, idle: Option<Duration>) {
    let elapsed_ms = timing.elapsed().as_millis() as u64;
    let events = timing.events_seen;
    let timeout_secs = timeout.as_secs();
    let idle_ms = idle.map(|d| d.as_millis() as u64).unwrap_or(0);
    match timeout_phase(timing) {
        WatchdogPhase::NoBytes => crate::log_lifecycle!(
            warn,
            "Stream timeout [no_bytes] after {}s: no bytes received (0 SSE events, no first token)",
            timeout_secs
        ),
        WatchdogPhase::EventsWithoutToken => crate::log_lifecycle!(
            warn,
            "Stream timeout [events_without_token] after {}s: {} SSE event(s) flowed but no assistant token (elapsed {}ms)",
            timeout_secs,
            events,
            elapsed_ms
        ),
        WatchdogPhase::SlowBody => crate::log_lifecycle!(
            warn,
            "Stream timeout [slow_body] after {}s: first_token_ms={:?}, {} SSE event(s), idle {}ms, elapsed {}ms",
            timeout_secs,
            timing.first_token_ms,
            events,
            idle_ms,
            elapsed_ms
        ),
    }
}

#[cfg(test)]
#[path = "stream_watchdog_tests.rs"]
mod tests;
