//! Live turn-progress tracking and stall-ring coordination for `SharedSession` / `SessionRegistry` (#803).

use std::sync::atomic::Ordering;
use std::time::Instant;

use chrono::Utc;

use super::query_engine::EngineEvent;
use super::shared_session::{SessionRegistry, SharedSession};
use super::turn_progress::{normalize_stall_threshold, StallIncident, TurnProgressView};

impl SharedSession {
    /// Mark the start of an active turn's progress window (#803).
    pub async fn begin_turn_progress(&self) {
        let mut p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        p.begin_turn(Instant::now(), Utc::now());
    }

    /// Update monotonic progress timestamps and usage/tool counters from a streamed event.
    pub async fn observe_engine_event(&self, event: &EngineEvent) {
        let mut p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        p.observe_event(event, Instant::now(), Utc::now());
    }

    /// Close the active turn's progress window synchronously (e.g. `Drop` guards).
    pub fn end_turn_progress_sync(&self) {
        let mut p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        p.end_turn();
    }

    /// Close the active turn's progress window while preserving cumulative tokens/cost.
    pub async fn end_turn_progress(&self) {
        self.end_turn_progress_sync();
    }

    /// Read-only view using caller-sampled `turn_busy` (never consumes episode warning).
    pub async fn peek_progress_for_busy(
        &self,
        turn_busy: bool,
        threshold_secs: u64,
    ) -> TurnProgressView {
        let p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        p.peek(turn_busy, Instant::now(), threshold_secs)
    }

    /// Sample and evaluate stall state using caller-sampled `turn_busy` so
    /// `turn_busy` and `turn_started_at`/`turn_stalled` stay atomic.
    pub async fn evaluate_progress_for_busy(
        &self,
        turn_busy: bool,
        threshold_secs: u64,
    ) -> (TurnProgressView, Option<u64>) {
        let mut p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        p.evaluate(turn_busy, Instant::now(), threshold_secs)
    }

    /// Sample this session's current turn progress and stall flag without blocking
    /// on the engine lock, returning `(view, newly_stalled_secs)`.
    pub async fn evaluate_progress(&self, threshold_secs: u64) -> (TurnProgressView, Option<u64>) {
        let turn_busy = self.has_active_submitter().await;
        self.evaluate_progress_for_busy(turn_busy, threshold_secs)
            .await
    }
}

impl SessionRegistry {
    pub fn set_stall_threshold_secs(&self, raw: u64) {
        self.stall_threshold_secs
            .store(normalize_stall_threshold(raw), Ordering::Relaxed);
    }

    pub fn stall_threshold_secs(&self) -> u64 {
        self.stall_threshold_secs.load(Ordering::Relaxed)
    }

    pub fn record_stall(&self, session_id: &str, stalled_secs: u64, model: &str) {
        let mut ring = self.stall_ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.push(session_id, stalled_secs, model);
    }

    #[cfg(test)]
    pub fn record_stall_for_test(&self, session_id: &str, stalled_secs: u64, model: &str) {
        self.record_stall(session_id, stalled_secs, model);
    }

    pub fn recent_stalls(&self) -> Vec<StallIncident> {
        let ring = self.stall_ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.snapshot()
    }

    /// Sweep all live sessions for newly crossed stall episodes, logging once
    /// per episode and returning `(active_turns, stalled_turns, overdue_turns)`
    /// (#802, #803, #850).
    ///
    /// An overdue tool is not model silence, so it never creates a stall
    /// incident, but it *is* an unhealthy turn: the watchdog must withhold its
    /// heartbeat for it or a hung tool would keep the daemon "healthy" forever.
    pub async fn sweep_stalls(&self) -> (usize, usize, usize) {
        let live = self.live_sessions().await;
        let threshold = self.stall_threshold_secs();
        let mut active = 0usize;
        let mut stalled = 0usize;
        let mut overdue = 0usize;
        for (id, session) in live {
            let busy = session.has_active_submitter().await;
            if !busy {
                continue;
            }
            active += 1;
            let (view, newly_stalled) = session.evaluate_progress_for_busy(busy, threshold).await;
            // `turn_stalled` is false while a tool is in flight (#850), so an
            // overdue tool can never create a stall incident here. `evaluate`
            // still gates `newly_stalled` on it, preserving warn-once semantics.
            if view.turn_stalled {
                stalled += 1;
            }
            if view.tool_overdue {
                overdue += 1;
            }
            if let Some(secs) = newly_stalled {
                crate::log_lifecycle!(
                    warn,
                    session_id = %id,
                    stalled_secs = secs,
                    "Turn progress stalled past threshold"
                );
                self.record_stall(&id, secs, "");
            }
        }
        (active, stalled, overdue)
    }
}
