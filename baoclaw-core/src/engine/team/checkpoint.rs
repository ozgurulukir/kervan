//! Checkpoint gate for human-in-the-loop and interactive team execution.
//!
//! Enables pausing team execution between waves, waiting for user confirmation
//! or state injection, and resuming or aborting execution cleanly.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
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

    /// Resume execution.
    pub fn resume(&self) {
        self.pause_requested.store(false, Ordering::Relaxed);
        self.is_paused.store(false, Ordering::Relaxed);
        self.resume_notify.notify_waiters();
    }

    /// Check if we should pause at this wave boundary.
    pub fn should_pause(&self) -> bool {
        self.step_by_step.load(Ordering::Relaxed) || self.pause_requested.load(Ordering::Relaxed)
    }

    /// Mark as paused and wait until `resume()` is called.
    pub async fn wait_for_resume(&self) {
        self.is_paused.store(true, Ordering::Relaxed);
        self.resume_notify.notified().await;
        self.is_paused.store(false, Ordering::Relaxed);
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
}
