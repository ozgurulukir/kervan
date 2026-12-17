//! Fixture tick engine (Plan 24D slices D1b-ii + D1c-ii): state, governance,
//! emits, and the event-trigger queue.
//!
//! Governance model: every fire belongs to exactly one *chain*. A schedule
//! fire or a fresh event trigger starts its own chain (one visit — never
//! trips); only fixture→fixture re-entries under the SAME chain accumulate
//! visits in the [`HopTracker`], so a fixture output that loops back through
//! a trigger is bounded by its own `budget.max_hops` while ordinary runs are
//! never penalized.

mod hop;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
mod tick;

pub use hop::HopTracker;
pub use tick::TickReport;

use super::registry::{default_fixture_dir, FixtureRegistry};
use super::render::{render_template, FixtureContext, FixtureDispatcher};
use super::spec::{is_due, FixtureSpec, TriggerSpec};
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use chrono::{DateTime, Utc};
use std::sync::atomic::{AtomicU64, Ordering};
use tick::{in_quiet_hours, skip_event, truncate_summary};

/// Monotonic source for fresh trigger-chain ids (unique per queued event).
static CHAIN_SEQ: AtomicU64 = AtomicU64::new(0);

/// One queued event trigger plus the chain id it must fire under. `chain` is
/// the originating fixture run's governance chain when the event is itself
/// the output of a fixture run (the drain-site notify extracts it from the
/// envelope) — the tick re-enters THAT chain so the [`HopTracker`] sees
/// fixture→fixture loops; `None` marks an external event that starts a fresh
/// chain. Queue entries coalesce on the full `(trigger, chain)` pair: a burst
/// from one source fires once, distinct chains queue alongside each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedTrigger {
    pub(crate) trigger: TriggerSpec,
    pub(crate) chain: Option<String>,
}

/// The deterministic fixture tick loop (24D D1b-ii): owns the registry, the
/// persisted last-run state, the hop breaker, and the dispatcher seam. One
/// [`tick`](FixtureEngine::tick) fires every schedule-due fixture (and drains
/// queued event triggers first); [`on_trigger`](FixtureEngine::on_trigger)
/// fires every fixture listening to an event trigger. Governance gates
/// (quiet hours, hop limit) run in code before anything reaches the
/// dispatcher, and every fire emits `fixture.run.start` / `fixture.run.end`
/// to the global feed with consumption extras. The engine starts disabled;
/// the daemon flips it on via `config.fixtures.enabled`.
pub struct FixtureEngine {
    registry: FixtureRegistry,
    last_run: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>>,
    state_path: std::path::PathBuf,
    dispatcher: std::sync::Arc<dyn FixtureDispatcher>,
    context_fn: std::sync::Arc<dyn Fn() -> FixtureContext + Send + Sync>,
    hop: std::sync::Mutex<HopTracker>,
    enabled: bool,
    /// Set when the persisted state file existed but could not be parsed
    /// (torn write, hand edit). With last_run unknown, schedule fires are
    /// quarantined — treating "unknown" as "everything is due" would
    /// re-fire every scheduled fixture after one crash. Event-triggered
    /// fires still run (explicit requests, not schedule replay) and their
    /// persist heals the state, lifting the quarantine.
    state_suspect: bool,
    /// Monotonic run counter so every dispatched run carries a unique
    /// `run_id`, even when two fires land in the same second.
    run_seq: u64,
    /// Event triggers queued since the last tick (24D D1c-ii). Producers push
    /// through the shared Arc (see `TRIGGER_QUEUE` / `notify_mailbox_delivered`)
    /// so a notify never locks the engine itself — a fixture dispatch can hold
    /// the engine mutex for a whole team run, and the mailbox drain path must
    /// not stall behind it. `tick` drains the queue before schedule checks.
    /// Entries coalesce at queue time on the `(trigger, chain)` pair: a burst
    /// of N deliveries from one source runs the triggered fixture once, not
    /// N times; deliveries from distinct chains queue alongside each other so
    /// each fire re-enters its own chain.
    trigger_queue: std::sync::Arc<std::sync::Mutex<Vec<QueuedTrigger>>>,
    /// Test-only sink for observing emitted feed events without touching the
    /// process-global feed.
    #[cfg(test)]
    feed_sink: Option<std::sync::Arc<std::sync::Mutex<Vec<FeedEvent>>>>,
}

impl FixtureEngine {
    /// Builds an engine over `registry`, best-effort loading prior run state
    /// from `<fixture_dir>/.state.json`.
    pub fn new(
        registry: FixtureRegistry,
        dispatcher: std::sync::Arc<dyn FixtureDispatcher>,
        context_fn: std::sync::Arc<dyn Fn() -> FixtureContext + Send + Sync>,
    ) -> Self {
        let mut engine = Self {
            registry,
            last_run: std::collections::HashMap::new(),
            state_path: default_fixture_dir()
                .map(|dir| dir.join(".state.json"))
                .unwrap_or_default(),
            dispatcher,
            context_fn,
            hop: std::sync::Mutex::new(HopTracker::default()),
            enabled: false,
            state_suspect: false,
            run_seq: 0,
            trigger_queue: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            #[cfg(test)]
            feed_sink: None,
        };
        engine.load_state();
        engine
    }

    #[cfg(test)]
    pub(crate) fn with_feed_sink(
        mut self,
        sink: std::sync::Arc<std::sync::Mutex<Vec<FeedEvent>>>,
    ) -> Self {
        self.feed_sink = Some(sink);
        self
    }

    fn emit_feed(&self, event: FeedEvent) {
        #[cfg(test)]
        if let Some(ref sink) = self.feed_sink {
            sink.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(event.clone());
        }
        emit_global(event);
    }

    /// Builder override for the persisted state file (startup points this at
    /// the configured fixture directory; tests point it at a tempdir).
    /// Re-reads run state from the new path so a second engine over the same
    /// file resumes the schedule instead of refiring.
    pub fn with_state_path(mut self, p: std::path::PathBuf) -> Self {
        self.state_path = p;
        self.last_run.clear();
        self.state_suspect = false;
        self.load_state();
        self
    }

    /// Enables/disables the fixture loop (wired to `config.fixtures.enabled`).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Whether the loop is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Best-effort load of `{ "fixture-id": "rfc3339", ... }` run state. A
    /// missing file is the normal first boot (no-op). A corrupt one is
    /// quarantined (`<state>.corrupt` backup) and marks the state suspect:
    /// last-run times are unknown, so schedule fires are skipped rather
    /// than treating every fixture as due — one torn write must not
    /// re-fire every schedule (issue #418). Governance gates still apply
    /// on every fire.
    fn load_state(&mut self) {
        let Ok(content) = std::fs::read_to_string(&self.state_path) else {
            return;
        };
        let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&content)
        else {
            crate::log_lifecycle!(
                error,
                "[fixture] ERROR: run state at {} is corrupt (torn write or bad edit); \
                 quarantining it and SKIPPING schedule fires until the state is rewritten. \
                 Event-triggered fixtures still fire and will heal the state.",
                self.state_path.display()
            );
            self.last_run.clear();
            self.state_suspect = true;
            let backup = self.state_path.with_extension("json.corrupt");
            if let Err(e) = std::fs::rename(&self.state_path, &backup) {
                crate::log_lifecycle!(
                    warn,
                    "[fixture] WARNING: could not quarantine corrupt state to {}: {}",
                    backup.display(),
                    e
                );
            }
            return;
        };
        for (id, value) in map {
            if let Some(ts) = value.as_str() {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                    self.last_run.insert(id, dt.with_timezone(&Utc));
                }
            }
        }
    }

    /// Best-effort persist of `last_run` (same shape as [`Self::load_state`]).
    /// Atomic write via temp file + rename: a crash or ENOSPC mid-write must
    /// never tear the state file — a torn file would quarantine every
    /// schedule (see [`Self::load_state`]). A successful rewrite clears the
    /// corrupt-state quarantine.
    fn persist_state(&mut self) {
        if self.state_path.as_os_str().is_empty() {
            // No state root: keep no run state rather than inventing a
            // cwd-relative `./.state.json` (#669).
            return;
        }
        let mut map = serde_json::Map::new();
        for (id, dt) in &self.last_run {
            map.insert(id.clone(), serde_json::Value::String(dt.to_rfc3339()));
        }
        match serde_json::to_string_pretty(&map) {
            Ok(body) => match crate::fs_atomic::write_atomic(&self.state_path, body.as_bytes()) {
                Ok(()) => self.state_suspect = false,
                Err(e) => {
                    crate::log_lifecycle!(
                        warn,
                        "[fixture] WARNING: could not persist run state: {e}"
                    )
                }
            },
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[fixture] WARNING: could not serialize run state: {e}"
                )
            }
        }
    }

    /// Fire one fixture now as part of `chain`: quiet-hours gate → hop gate
    /// (bounded by the fixture's own `budget.max_hops`) → `fixture.run.start`
    /// emit → render → dispatch → `fixture.run.end` emit (with consumption
    /// extras) → record + persist last-run on success only. Failed runs
    /// still appear in [`TickReport::fired`] (they did dispatch) but do not
    /// advance the schedule (#1186). `Ok(id)` on dispatch;
    /// `Err(reason)` when a gate declined (reason lands in
    /// [`TickReport::skipped`]).
    fn fire(
        &mut self,
        spec: &FixtureSpec,
        now: DateTime<Utc>,
        chain: &str,
    ) -> Result<String, String> {
        // Gate 1: quiet hours (delivery window, governance-lite).
        if let Some(contract) = &spec.output_contract {
            if let Some(q) = contract.quiet_hours {
                if in_quiet_hours(q, now) {
                    let reason = format!("quiet hours ({},{})", q.0, q.1);
                    emit_global(skip_event(&spec.id, chain, &reason));
                    return Err(reason);
                }
            }
        }
        // Gate 2: hop/cycle breaker, scoped to this fire's chain. Fresh
        // chains carry a single visit; only re-entries under the same chain
        // can trip the breaker.
        let max_hops = spec.budget.max_hops;
        let hop_rejected = {
            let mut hop = self.hop.lock().unwrap_or_else(|e| e.into_inner());
            !hop.allow(chain, max_hops, now)
        };
        if hop_rejected {
            // The skip emit rides NO lock: the feed write is blocking file
            // I/O and must never happen while the hop mutex is held.
            let reason = format!("hop limit reached (chain {chain})");
            emit_global(skip_event(&spec.id, chain, &reason));
            return Err(reason);
        }
        self.run_seq += 1;
        let run_id = format!("{}:{}:{}", spec.id, now.timestamp(), self.run_seq);
        self.emit_feed(
            FeedEvent::new(EventKind::FixtureRunStart)
                .reason(format!("fixture '{}' firing", spec.id))
                .correlation_id(chain.to_string())
                .extra("fixture", serde_json::Value::from(spec.id.clone()))
                .extra("toolbelt", serde_json::Value::from(spec.toolbelt.len())),
        );
        let ctx = (self.context_fn)();
        let rendered = render_template(spec, &ctx);
        // Catch unwinds across the dispatcher boundary so a panicking dispatch
        // never leaves `fixture.run.start` without its terminal
        // `fixture.run.end` record (#710).
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.dispatcher.dispatch(spec, rendered, &run_id, chain)
        })) {
            Ok(outcome) => outcome,
            Err(payload) => {
                let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "non-string panic payload".to_string()
                };
                crate::log_lifecycle!(
                    error,
                    run_id = %run_id,
                    "[fixture] ERROR: dispatcher panicked for '{}' run {run_id}: {msg}",
                    spec.id
                );
                super::render::FixtureRunOutcome {
                    ok: false,
                    tokens_used: 0,
                    cost_usd: 0.0,
                    duration_ms: 0,
                    summary: format!("dispatcher panicked: {msg}"),
                }
            }
        };
        self.emit_feed(
            FeedEvent::new(EventKind::FixtureRunEnd)
                .reason(format!("fixture '{}' run {run_id}", spec.id))
                .correlation_id(chain.to_string())
                .extra("ok", serde_json::Value::from(outcome.ok))
                .extra("tokens_used", serde_json::Value::from(outcome.tokens_used))
                .extra("cost_usd", serde_json::Value::from(outcome.cost_usd))
                .extra("duration_ms", serde_json::Value::from(outcome.duration_ms))
                .extra(
                    "summary",
                    serde_json::Value::from(truncate_summary(&outcome.summary, 200)),
                ),
        );
        // A dispatched run does not consume a schedule slot unless it
        // actually succeeded (#1186): a `ok:false` outcome or a caught
        // dispatcher panic still emits its terminal feed event, but leaves
        // `last_run` untouched so the next tick retries the schedule. Gate
        // declines return earlier and never reach this point either.
        if outcome.ok {
            self.last_run.insert(spec.id.clone(), now);
            self.persist_state();
        }
        Ok(spec.id.clone())
    }

    /// Fires every schedule-due fixture at `now`. No-op when disabled. Each
    /// schedule fire starts a fresh chain — a scheduled run is never a
    /// recursion, so it cannot trip the breaker.
    pub fn tick(&mut self, now: DateTime<Utc>) -> TickReport {
        let mut report = TickReport::default();
        if !self.enabled {
            return report;
        }
        // Snapshot the quarantine flag before any event fire can heal the
        // state: a schedule whose last run is unknown must not replay inside
        // the same tick that happens to heal the file.
        let quarantined = self.state_suspect;
        // Drain queued event triggers (24D D1c-ii) before schedule checks so a
        // notify delivered since the last tick fires in this tick. A poisoned
        // queue mutex drops the batch rather than wedging the loop.
        let queued: Vec<QueuedTrigger> = match self.trigger_queue.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => Vec::new(),
        };
        for entry in &queued {
            let r = self.fire_trigger(&entry.trigger, entry.chain.as_deref(), now);
            report.fired.extend(r.fired);
            report.skipped.extend(r.skipped);
        }
        let due: Vec<FixtureSpec> = self
            .registry
            .all()
            .iter()
            .filter(|spec| {
                spec.schedule.is_some()
                    && is_due(
                        spec.schedule.as_ref(),
                        self.last_run.get(&spec.id).copied(),
                        now,
                    )
            })
            .cloned()
            .collect();
        // Quarantine: with the persisted last-run state unreadable we cannot
        // tell what already fired, so schedule fires are skipped — not
        // replayed from an empty map. An event-triggered fire rewrites the
        // state and lifts the quarantine for subsequent ticks.
        for spec in &due {
            if quarantined {
                report.skipped.push((
                    spec.id.clone(),
                    "run state unreadable (quarantined); refusing to re-fire schedules until the state is rewritten".to_string(),
                ));
                continue;
            }
            let chain = format!("sched:{}:{}", spec.id, now.timestamp_millis());
            match self.fire(spec, now, &chain) {
                Ok(id) => report.fired.push(id),
                Err(reason) => report.skipped.push((spec.id.clone(), reason)),
            }
        }
        report
    }

    /// Fires every fixture listening to `trigger` (event path). No-op when
    /// disabled. The whole event shares one chain: `chain` is the
    /// originating chain id when this event is itself the output of a
    /// fixture run (the drain-site notify extracts it from the delivered
    /// envelope so loops accumulate visits), `None` for a fresh external
    /// event.
    fn fire_trigger(
        &mut self,
        trigger: &TriggerSpec,
        chain: Option<&str>,
        now: DateTime<Utc>,
    ) -> TickReport {
        let mut report = TickReport::default();
        if !self.enabled {
            return report;
        }
        let fresh;
        let chain: &str = match chain {
            Some(c) => c,
            None => {
                fresh = format!(
                    "trig:{}:{}",
                    trigger.key(),
                    CHAIN_SEQ.fetch_add(1, Ordering::Relaxed)
                );
                &fresh
            }
        };
        let matching: Vec<FixtureSpec> = self
            .registry
            .all()
            .iter()
            .filter(|spec| spec.trigger.as_ref() == Some(trigger))
            .cloned()
            .collect();
        for spec in &matching {
            match self.fire(spec, now, chain) {
                Ok(id) => report.fired.push(id),
                Err(reason) => report.skipped.push((spec.id.clone(), reason)),
            }
        }
        report
    }

    /// Public event path: fires matching fixtures under a fresh chain.
    pub fn on_trigger(&mut self, trigger: &TriggerSpec, now: DateTime<Utc>) -> TickReport {
        self.fire_trigger(trigger, None, now)
    }

    /// Queues an event trigger for the next `tick` without touching engine
    /// state. No-op while disabled (queued events would never drain anyway).
    /// A poisoned queue mutex drops the event rather than panicking the
    /// producer — notifications are best-effort. Entries coalesce on the
    /// `(trigger, chain)` pair: a burst of N mailbox deliveries with the same
    /// provenance between two ticks queues a single triage run, not N, while
    /// a distinct source chain still queues alongside.
    pub fn queue_trigger(&self, trigger: TriggerSpec, chain: Option<String>) {
        if !self.enabled {
            return;
        }
        let entry = QueuedTrigger { trigger, chain };
        // Poisoned mutex: drop the event, never poison the caller.
        if let Ok(mut q) = self.trigger_queue.lock() {
            if !q.contains(&entry) {
                q.push(entry);
            }
        }
    }

    /// Shared queue handle for process-global producers (see
    /// `TRIGGER_QUEUE`). Pushing through this Arc never locks the engine
    /// itself, so a notify cannot stall behind an in-flight dispatch.
    pub(crate) fn trigger_queue_arc(&self) -> std::sync::Arc<std::sync::Mutex<Vec<QueuedTrigger>>> {
        std::sync::Arc::clone(&self.trigger_queue)
    }
}
