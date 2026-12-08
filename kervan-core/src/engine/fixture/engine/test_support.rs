//! Shared fixtures for engine/globals tests (same crate, test builds only).

use super::super::render::FixtureRunOutcome;
use super::super::spec::ScheduleSpec;
use super::*;
use chrono::TimeZone;
use std::sync::atomic::AtomicUsize;

/// Test dispatcher: counts dispatches, records run ids and the governance
/// chain each fire ran under, reports fixed consumption.
pub(crate) struct RecordingDispatcher {
    calls: AtomicUsize,
    run_ids: std::sync::Mutex<Vec<String>>,
    chains: std::sync::Mutex<Vec<String>>,
}

impl RecordingDispatcher {
    pub(crate) fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            run_ids: std::sync::Mutex::new(Vec::new()),
            chains: std::sync::Mutex::new(Vec::new()),
        }
    }
    pub(crate) fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    pub(crate) fn run_ids(&self) -> Vec<String> {
        self.run_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    /// The governance chain of every dispatch, in dispatch order.
    pub(crate) fn chains(&self) -> Vec<String> {
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl FixtureDispatcher for RecordingDispatcher {
    fn dispatch(
        &self,
        _spec: &FixtureSpec,
        _rendered_prompt: String,
        run_id: &str,
        chain: &str,
    ) -> FixtureRunOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.run_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(run_id.to_string());
        self.chains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(chain.to_string());
        FixtureRunOutcome {
            ok: true,
            tokens_used: 11,
            cost_usd: 0.02,
            duration_ms: 7,
            summary: "recording".to_string(),
        }
    }
}

/// Unique temp dir for engine state files.
pub(crate) fn temp_state_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fixture-engine-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

pub(crate) fn scheduled_spec(id: &str, schedule: ScheduleSpec) -> FixtureSpec {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "schedule": schedule,
        "template": "Tick me."
    }))
    .expect("valid fixture spec")
}

pub(crate) fn triggered_spec(id: &str, trigger: TriggerSpec) -> FixtureSpec {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "trigger": trigger,
        "template": "Trigger me."
    }))
    .expect("valid fixture spec")
}

pub(crate) fn quiet_spec(id: &str, quiet: (u8, u8), schedule: ScheduleSpec) -> FixtureSpec {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "schedule": schedule,
        "template": "Quiet.",
        "output_contract": { "quiet_hours": [quiet.0, quiet.1] }
    }))
    .expect("valid fixture spec")
}

pub(crate) fn engine_with(
    specs: &[FixtureSpec],
    dispatcher: std::sync::Arc<dyn FixtureDispatcher>,
    state: std::path::PathBuf,
) -> FixtureEngine {
    let registry = FixtureRegistry::from_specs(specs);
    FixtureEngine::new(
        registry,
        dispatcher,
        std::sync::Arc::new(|| FixtureContext {
            date: "2026-07-14".to_string(),
            time: "09:30".to_string(),
            mailbox_lines: Vec::new(),
        }),
    )
    .with_state_path(state)
}

pub(crate) fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
}
