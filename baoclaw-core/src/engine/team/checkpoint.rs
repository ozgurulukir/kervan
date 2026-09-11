//! Checkpoint gate for human-in-the-loop and interactive team execution.
//!
//! Enables pausing team execution between waves, waiting for user confirmation
//! or state injection, and resuming or aborting execution cleanly.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

/// Controls execution flow at wave boundaries.
#[derive(Clone, Default)]
pub struct CheckpointGate {
    /// Whether step-by-step mode is enabled (automatically pauses at every wave).
    step_by_step: Arc<AtomicBool>,
    /// Whether an explicit pause has been requested.
    pause_requested: Arc<AtomicBool>,
    /// Whether the gate is currently paused waiting for resume.
    is_paused: Arc<AtomicBool>,
    /// Monotonically increasing pause generation counter.
    pause_gen: Arc<AtomicU64>,
    /// Monotonically increasing resume generation counter.
    resume_gen: Arc<AtomicU64>,
    /// Notify handle to wake up waiting executor.
    resume_notify: Arc<Notify>,
    /// State injected during pause to be merged into SharedState.
    injected_state: Arc<Mutex<HashMap<String, serde_json::Value>>>,
}

impl CheckpointGate {
    /// Create a new CheckpointGate.
    pub fn new(step_by_step: bool) -> Self {
        Self {
            step_by_step: Arc::new(AtomicBool::new(step_by_step)),
            pause_requested: Arc::new(AtomicBool::new(false)),
            is_paused: Arc::new(AtomicBool::new(false)),
            pause_gen: Arc::new(AtomicU64::new(0)),
            resume_gen: Arc::new(AtomicU64::new(0)),
            resume_notify: Arc::new(Notify::new()),
            injected_state: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Check if step_by_step is enabled.
    pub fn is_step_by_step(&self) -> bool {
        self.step_by_step.load(Ordering::Relaxed)
    }

    /// Set step_by_step mode.
    pub fn set_step_by_step(&self, enabled: bool) {
        self.step_by_step.store(enabled, Ordering::Relaxed);
    }

    /// Request a pause at the next checkpoint.
    pub fn request_pause(&self) {
        self.pause_requested.store(true, Ordering::Relaxed);
    }

    /// Check if currently paused.
    pub fn is_paused(&self) -> bool {
        self.is_paused.load(Ordering::Relaxed)
    }

    /// Inject key-value state while paused.
    pub async fn inject_state(&self, key: impl Into<String>, value: serde_json::Value) {
        let mut state = self.injected_state.lock().await;
        state.insert(key.into(), value);
    }

    /// Inject multiple key-value pairs while paused.
    pub async fn inject_states(&self, pairs: HashMap<String, serde_json::Value>) {
        let mut state = self.injected_state.lock().await;
        for (k, v) in pairs {
            state.insert(k, v);
        }
    }

    /// Drain injected state to apply to SharedState.
    pub async fn drain_injected_state(&self) -> HashMap<String, serde_json::Value> {
        let mut state = self.injected_state.lock().await;
        std::mem::take(&mut *state)
    }

    /// Check if we should pause at this wave boundary.
    pub fn should_pause(&self) -> bool {
        self.step_by_step.load(Ordering::Relaxed) || self.pause_requested.load(Ordering::Relaxed)
    }

    /// Enter paused state and increment pause generation.
    pub fn enter_pause(&self) {
        self.is_paused.store(true, Ordering::SeqCst);
        self.pause_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// Resume execution.
    pub fn resume(&self) {
        self.pause_requested.store(false, Ordering::SeqCst);
        self.is_paused.store(false, Ordering::SeqCst);
        let target = self.pause_gen.load(Ordering::SeqCst);
        self.resume_gen.store(target, Ordering::SeqCst);
        self.resume_notify.notify_waiters();
    }

    /// Wait until `resume()` is called for the current pause generation.
    pub async fn wait_for_resume(&self) {
        let target_gen = self.pause_gen.load(Ordering::SeqCst);
        while self.resume_gen.load(Ordering::SeqCst) < target_gen {
            let notified = self.resume_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.resume_gen.load(Ordering::SeqCst) >= target_gen {
                break;
            }
            notified.await;
        }
        self.is_paused.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_checkpoint_gate_pause_and_resume() {
        let gate = CheckpointGate::new(false);
        assert!(!gate.should_pause());

        gate.request_pause();
        assert!(gate.should_pause());
        gate.enter_pause();

        let gate_clone = gate.clone();
        let handle = tokio::spawn(async move {
            gate_clone.wait_for_resume().await;
            true
        });

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(gate.is_paused());

        gate.inject_state("foo", json!("bar")).await;
        gate.resume();

        let resumed = handle.await.unwrap();
        assert!(resumed);
        assert!(!gate.is_paused());

        let injected = gate.drain_injected_state().await;
        assert_eq!(injected.get("foo"), Some(&json!("bar")));
    }

    #[tokio::test]
    async fn test_checkpoint_gate_resume_before_wait() {
        let gate = CheckpointGate::new(false);
        gate.request_pause();
        assert!(gate.should_pause());

        // Enter pause and resume immediately BEFORE wait_for_resume is called
        gate.enter_pause();
        gate.resume();

        // wait_for_resume must not deadlock
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            gate.wait_for_resume(),
        )
        .await
        .expect("wait_for_resume should not deadlock when resume was called beforehand");
        assert!(!gate.is_paused());
    }
}
