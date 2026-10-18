//! Fixture tick engine (Plan 24D slices D1b-ii + D1c-ii): state, governance,
//! emits, and the event-trigger queue.
//!
//! Governance model: every fire belongs to exactly one *chain*. A schedule
//! fire or a fresh event trigger starts its own chain (one visit — never
//! trips); only fixture→fixture re-entries under the SAME chain accumulate
//! visits in the [`HopTracker`], so a fixture output that loops back through
//! a trigger is bounded by its own `budget.max_hops` while ordinary runs are
//! never penalized.

use super::registry::{default_fixture_dir, FixtureRegistry};
use super::render::{render_template, FixtureContext, FixtureDispatcher};
use super::spec::{is_due, FixtureSpec, TriggerSpec};
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use chrono::{DateTime, Timelike, Utc};
use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic source for fresh trigger-chain ids (unique per queued event).
static CHAIN_SEQ: AtomicU64 = AtomicU64::new(0);

/// Soft cap on tracked chains before TTL eviction kicks in.
const CHAIN_MAP_SOFT_CAP: usize = 1024;
/// Chains untouched for this long are evictable (seconds).
const CHAIN_TTL_SECS: i64 = 3600;

/// Cycle breaker for fixture→fixture hop chains. Visits are keyed by chain
/// id: fresh chains start at one visit (a run is not recursion), and only
/// re-entries under the same chain accumulate toward the firing fixture's
/// `budget.max_hops`. When the count exceeds `max_hops`, [`HopTracker::allow`]
/// returns `false` and the engine declines to fire instead of recursing.
#[derive(Default)]
pub struct HopTracker {
    chains: std::collections::HashMap<String, ChainVisit>,
}

struct ChainVisit {
    visits: u8,
    last_seen: DateTime<Utc>,
}

impl HopTracker {
    /// Record one visit for `chain`; `true` while the chain's running count
    /// is within `max_hops`, `false` once the breaker has tripped.
    ///
    /// Chains idle past [`CHAIN_TTL_SECS`] are evicted once the map passes
    /// [`CHAIN_MAP_SOFT_CAP`], so per-fire fresh chain ids cannot grow the
    /// map without bound.
    pub fn allow(&mut self, chain: &str, max_hops: u8, now: DateTime<Utc>) -> bool {
        if self.chains.len() >= CHAIN_MAP_SOFT_CAP {
            self.chains.retain(|_, v| {
                now.signed_duration_since(v.last_seen).num_seconds() < CHAIN_TTL_SECS
            });
        }
        let entry = self.chains.entry(chain.to_string()).or_insert(ChainVisit {
            visits: 0,
            last_seen: now,
        });
        entry.visits = entry.visits.saturating_add(1);
        entry.last_seen = now;
        entry.visits <= max_hops
    }

    #[cfg(test)]
    fn visits(&self, chain: &str) -> u8 {
        self.chains.get(chain).map(|v| v.visits).unwrap_or(0)
    }
}

/// Result of one [`FixtureEngine`] tick: which fixtures fired (by id) and
/// which were skipped as `(id, reason)` — quiet hours, hop limit, etc.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickReport {
    /// Ids of fixtures that were dispatched this tick.
    pub fired: Vec<String>,
    /// `(id, reason)` for every due fixture the engine declined to fire.
    pub skipped: Vec<(String, String)>,
}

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

/// Truncate a run summary for the feed line (char-boundary safe).
fn truncate_summary(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// The `fixture.run.skip` feed record for a declined fire (issue #172 gap 2):
/// a governance skip must be auditable in the live feed, not only in the
/// in-memory [`TickReport`] — the 2026-10-17 self-feed loop diagnosis was
/// blinded exactly by this hole. Pure so the wire shape stays test-pinned;
/// the emission itself rides `emit_global` (a no-op until the daemon
/// bootstrap installs the feed).
fn skip_event(spec_id: &str, chain: &str, reason: &str) -> FeedEvent {
    FeedEvent::new(EventKind::FixtureRunSkip)
        .reason(format!("fixture '{spec_id}' skipped: {reason}"))
        .correlation_id(chain.to_string())
        .extra("fixture", serde_json::Value::from(spec_id.to_string()))
        .extra("reason", serde_json::Value::from(reason.to_string()))
}

/// Whether `now`'s UTC hour falls inside the quiet window `q.0..q.1`.
///
/// Pure (no clock reads). The window wraps midnight: `(23, 7)` is quiet
/// 23:00–06:59. `start == end` degenerates to "never quiet" (empty window);
/// the `end` hour itself is not quiet (half-open window).
fn in_quiet_hours(q: (u8, u8), now: DateTime<Utc>) -> bool {
    let (start, end) = q;
    let hour = u8::try_from(now.hour()).unwrap_or(0);
    if start == end {
        false
    } else if start < end {
        (start..end).contains(&hour)
    } else {
        hour >= start || hour < end
    }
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
            state_path: default_fixture_dir().join(".state.json"),
            dispatcher,
            context_fn,
            hop: std::sync::Mutex::new(HopTracker::default()),
            enabled: false,
            run_seq: 0,
            trigger_queue: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        engine.load_state();
        engine
    }

    /// Builder override for the persisted state file (startup points this at
    /// the configured fixture directory; tests point it at a tempdir).
    /// Re-reads run state from the new path so a second engine over the same
    /// file resumes the schedule instead of refiring.
    pub fn with_state_path(mut self, p: std::path::PathBuf) -> Self {
        self.state_path = p;
        self.last_run.clear();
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
    /// missing file is the normal first boot (no-op); a corrupt one resets
    /// to empty state with a warning (fail-open on state — governance gates
    /// still apply on every fire).
    fn load_state(&mut self) {
        let Ok(content) = std::fs::read_to_string(&self.state_path) else {
            return;
        };
        let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&content)
        else {
            eprintln!("[fixture] state corrupt, starting fresh");
            self.last_run.clear();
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
    fn persist_state(&self) {
        let mut map = serde_json::Map::new();
        for (id, dt) in &self.last_run {
            map.insert(id.clone(), serde_json::Value::String(dt.to_rfc3339()));
        }
        match serde_json::to_string_pretty(&map) {
            Ok(body) => {
                if let Err(e) = std::fs::write(&self.state_path, body) {
                    eprintln!("[fixture] WARNING: could not persist run state: {e}");
                }
            }
            Err(e) => eprintln!("[fixture] WARNING: could not serialize run state: {e}"),
        }
    }

    /// Fire one fixture now as part of `chain`: quiet-hours gate → hop gate
    /// (bounded by the fixture's own `budget.max_hops`) → `fixture.run.start`
    /// emit → render → dispatch → `fixture.run.end` emit (with consumption
    /// extras) → record + persist last-run. `Ok(id)` on dispatch;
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
            let mut hop = self.hop.lock().expect("hop tracker mutex poisoned");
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
        emit_global(
            FeedEvent::new(EventKind::FixtureRunStart)
                .reason(format!("fixture '{}' firing", spec.id))
                .correlation_id(chain.to_string())
                .extra("fixture", serde_json::Value::from(spec.id.clone()))
                .extra("toolbelt", serde_json::Value::from(spec.toolbelt.len())),
        );
        let ctx = (self.context_fn)();
        let rendered = render_template(spec, &ctx);
        let outcome = self.dispatcher.dispatch(spec, rendered, &run_id, chain);
        emit_global(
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
        self.last_run.insert(spec.id.clone(), now);
        self.persist_state();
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
        for spec in &due {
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

#[cfg(test)]
pub(crate) mod test_support {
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
            self.run_ids.lock().expect("run ids").clone()
        }
        /// The governance chain of every dispatch, in dispatch order.
        pub(crate) fn chains(&self) -> Vec<String> {
            self.chains.lock().expect("chains").clone()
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
                .expect("run ids")
                .push(run_id.to_string());
            self.chains.lock().expect("chains").push(chain.to_string());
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
}

#[cfg(test)]
mod tests {
    use super::super::spec::ScheduleSpec;
    use super::test_support::*;
    use super::*;

    #[test]
    fn quiet_hours_pure_matrix() {
        // Wrap-midnight window (23, 7): quiet 23:00–06:59.
        assert!(in_quiet_hours((23, 7), utc(2026, 7, 14, 23, 0, 0)));
        assert!(in_quiet_hours((23, 7), utc(2026, 7, 14, 2, 30, 0)));
        assert!(!in_quiet_hours((23, 7), utc(2026, 7, 14, 12, 0, 0)));
        assert!(!in_quiet_hours((23, 7), utc(2026, 7, 14, 7, 0, 0))); // end exclusive
                                                                      // Same-day window (9, 18).
        assert!(in_quiet_hours((9, 18), utc(2026, 7, 14, 9, 0, 0)));
        assert!(in_quiet_hours((9, 18), utc(2026, 7, 14, 17, 59, 0)));
        assert!(!in_quiet_hours((9, 18), utc(2026, 7, 14, 3, 0, 0)));
        assert!(!in_quiet_hours((9, 18), utc(2026, 7, 14, 18, 0, 0)));
        // Degenerate equal window: never quiet.
        assert!(!in_quiet_hours((9, 9), utc(2026, 7, 14, 9, 0, 0)));
        assert!(!in_quiet_hours((9, 9), utc(2026, 7, 14, 3, 0, 0)));
    }

    #[test]
    fn hop_breaker_scopes_to_chain_not_fixture() {
        let mut hop = HopTracker::default();
        let t = utc(2026, 10, 16, 9, 0, 0);
        // Fresh chains never trip, no matter how many accumulate.
        assert!(hop.allow("trig:a:1", 1, t));
        assert!(hop.allow("trig:a:2", 1, t));
        assert!(hop.allow("sched:b:1", 1, t));
        // Re-entries under ONE chain accumulate and trip at max_hops.
        assert!(hop.allow("loop", 2, t));
        assert!(hop.allow("loop", 2, t));
        assert!(!hop.allow("loop", 2, t));
        assert_eq!(hop.visits("loop"), 3);
    }

    #[test]
    fn hop_tracker_evicts_stale_chains_at_soft_cap() {
        let mut hop = HopTracker::default();
        let t0 = utc(2026, 10, 16, 9, 0, 0);
        for i in 0..CHAIN_MAP_SOFT_CAP {
            assert!(hop.allow(&format!("c{i}"), 4, t0));
        }
        assert_eq!(hop.chains.len(), CHAIN_MAP_SOFT_CAP);
        // One more insert at a much later instant evicts all stale chains.
        let t1 = t0 + chrono::Duration::hours(2);
        assert!(hop.allow("fresh", 4, t1));
        assert!(hop.chains.len() < CHAIN_MAP_SOFT_CAP);
        assert!(hop.chains.contains_key("fresh"));
    }

    #[test]
    fn tick_fires_due_and_persists_state() {
        let dir = temp_state_dir("fire");
        let state = dir.join(".state.json");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[scheduled_spec(
                "brief-every-hour",
                ScheduleSpec::EveryHours(1),
            )],
            dispatcher.clone(),
            state.clone(),
        );
        engine.set_enabled(true);
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired, vec!["brief-every-hour".to_string()]);
        assert!(report.skipped.is_empty());
        assert_eq!(dispatcher.count(), 1);
        assert!(state.exists(), "state file persisted after fire");
        let body = std::fs::read_to_string(&state).expect("state readable");
        assert!(body.contains("brief-every-hour"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tick_does_not_refire_before_interval() {
        let dir = temp_state_dir("no-refire");
        let state = dir.join(".state.json");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[scheduled_spec(
                "brief-every-hour",
                ScheduleSpec::EveryHours(1),
            )],
            dispatcher.clone(),
            state.clone(),
        );
        engine.set_enabled(true);
        let now = utc(2026, 7, 14, 9, 0, 0);
        assert_eq!(engine.tick(now).fired.len(), 1);
        // One minute later the 1h interval has not elapsed.
        let report = engine.tick(now + chrono::Duration::minutes(1));
        assert!(report.fired.is_empty());
        assert_eq!(dispatcher.count(), 1);
        // But just past the interval it is due again.
        let report = engine.tick(now + chrono::Duration::seconds(3601));
        assert_eq!(report.fired.len(), 1);
        assert_eq!(dispatcher.count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scheduled_fires_outlive_max_hops() {
        // Regression (24D review C2): the breaker must cap CHAINS, not a
        // fixture's total runs. A daily/every-N fixture keeps firing long
        // past max_hops=2 because every schedule fire starts a fresh chain.
        let dir = temp_state_dir("outlive");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[serde_json::from_value(serde_json::json!({
                "id": "brief-every-minute",
                "schedule": {"every_minutes": 1},
                "template": "Tick.",
                "budget": {"max_hops": 2}
            }))
            .expect("valid spec")],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let t0 = utc(2026, 7, 14, 9, 0, 0);
        for minute in 0..5i64 {
            let report = engine.tick(t0 + chrono::Duration::minutes(minute));
            assert!(
                report.skipped.is_empty(),
                "minute {minute}: {:?}",
                report.skipped
            );
            assert_eq!(report.fired.len(), 1);
        }
        assert_eq!(dispatcher.count(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trigger_chain_reentry_trips_breaker() {
        // A fixture→fixture loop (same chain) is bounded by the firing
        // fixture's budget.max_hops. This is the seam the future drain-site
        // notify will use: it passes the originating run's chain id.
        let dir = temp_state_dir("chain");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[serde_json::from_value(serde_json::json!({
                "id": "loop-prone",
                "trigger": {"mailbox_delivered": {}},
                "template": "Triage.",
                "budget": {"max_hops": 2}
            }))
            .expect("valid spec")],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let now = utc(2026, 7, 14, 9, 0, 0);
        // Chain root + one re-entry are allowed (max_hops=2)…
        let r = engine.fire_trigger(&TriggerSpec::MailboxDelivered, Some("fixture-run-1"), now);
        assert_eq!(r.fired, vec!["loop-prone".to_string()]);
        let r = engine.fire_trigger(&TriggerSpec::MailboxDelivered, Some("fixture-run-1"), now);
        assert_eq!(r.fired, vec!["loop-prone".to_string()]);
        // …the third visit under the same chain trips the breaker.
        let r = engine.fire_trigger(&TriggerSpec::MailboxDelivered, Some("fixture-run-1"), now);
        assert!(r.fired.is_empty());
        assert_eq!(
            r.skipped,
            vec![(
                "loop-prone".to_string(),
                "hop limit reached (chain fixture-run-1)".to_string()
            )]
        );
        // A fresh external event is a NEW chain and still fires.
        let r = engine.on_trigger(&TriggerSpec::MailboxDelivered, now);
        assert_eq!(r.fired, vec!["loop-prone".to_string()]);
        assert_eq!(dispatcher.count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_trigger_chain_accumulates_across_ticks() {
        // Issue #172 gap 1, end-to-end over the QUEUE path the live self-feed
        // loop rode (drain-site notify → TRIGGER_QUEUE → tick): re-entries
        // under one chain must accumulate visits across ticks and trip the
        // breaker, not restart a fresh chain per fire.
        let dir = temp_state_dir("queue-loop");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[serde_json::from_value(serde_json::json!({
                "id": "mailbox-duty",
                "trigger": {"mailbox_delivered": {}},
                "template": "Triage.",
                "budget": {"max_hops": 2}
            }))
            .expect("valid spec")],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let now = utc(2026, 7, 14, 9, 0, 0);
        // Each simulated delivery re-notifies under the SAME chain (the
        // producing run's governance chain, as the drain site extracts it).
        for tick in 0..2u64 {
            engine.queue_trigger(
                TriggerSpec::MailboxDelivered,
                Some("sched:mailbox-duty:1752478800000".to_string()),
            );
            let report = engine.tick(now + chrono::Duration::minutes(tick as i64));
            assert_eq!(
                report.fired,
                vec!["mailbox-duty".to_string()],
                "tick {tick}: within max_hops the loop keeps running"
            );
            assert!(report.skipped.is_empty());
        }
        // The third loop iteration trips the breaker — the unbounded 17x
        // self-feed loop is impossible on this path.
        engine.queue_trigger(
            TriggerSpec::MailboxDelivered,
            Some("sched:mailbox-duty:1752478800000".to_string()),
        );
        let report = engine.tick(now + chrono::Duration::minutes(2));
        assert!(report.fired.is_empty());
        assert_eq!(
            report.skipped,
            vec![(
                "mailbox-duty".to_string(),
                "hop limit reached (chain sched:mailbox-duty:1752478800000)".to_string()
            )]
        );
        assert_eq!(dispatcher.count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skip_event_pins_wire_shape() {
        // Issue #172 gap 2: the skip record's wire shape — consumers key on
        // the kind string, the correlation carries the chain, and the reason
        // is machine-readable without parsing the prose.
        let ev = skip_event("mailbox-duty", "sched:mailbox-duty:1", "hop limit reached");
        assert_eq!(ev.kind.as_str(), "fixture.run.skip");
        assert_eq!(ev.correlation_id.as_deref(), Some("sched:mailbox-duty:1"));
        let reason = ev.extra.iter().find(|(k, _)| k == "reason");
        assert_eq!(
            reason.map(|(_, v)| v.as_str().unwrap_or_default()),
            Some("hop limit reached")
        );
        let fixture = ev.extra.iter().find(|(k, _)| k == "fixture");
        assert_eq!(
            fixture.map(|(_, v)| v.as_str().unwrap_or_default()),
            Some("mailbox-duty")
        );
        assert!(ev
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("mailbox-duty"));
    }

    #[test]
    fn run_ids_are_unique_across_fires() {
        let dir = temp_state_dir("run-ids");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[scheduled_spec(
                "brief-every-minute",
                ScheduleSpec::EveryMinutes(1),
            )],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let now = utc(2026, 7, 14, 9, 0, 0);
        // Two fires within the SAME second must still get distinct run ids.
        engine.last_run.clear();
        engine.tick(now);
        engine.last_run.clear();
        engine.tick(now);
        let ids = dispatcher.run_ids();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_engine_is_noop() {
        let dir = temp_state_dir("disabled");
        let state = dir.join(".state.json");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[scheduled_spec(
                "brief-every-minute",
                ScheduleSpec::EveryMinutes(1),
            )],
            dispatcher.clone(),
            state.clone(),
        );
        // new() starts disabled (loop is config-gated).
        assert!(!engine.is_enabled());
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert!(report.fired.is_empty());
        assert!(report.skipped.is_empty());
        let trig = engine.on_trigger(&TriggerSpec::Wake, utc(2026, 7, 14, 9, 0, 0));
        assert!(trig.fired.is_empty());
        assert_eq!(dispatcher.count(), 0);
        assert!(!state.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn on_trigger_fires_matching_only() {
        let dir = temp_state_dir("trigger");
        let state = dir.join(".state.json");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[
                triggered_spec("wake-duty", TriggerSpec::Wake),
                triggered_spec("mailbox-duty", TriggerSpec::MailboxDelivered),
                scheduled_spec("timer-duty", ScheduleSpec::EveryMinutes(5)),
            ],
            dispatcher.clone(),
            state.clone(),
        );
        engine.set_enabled(true);
        let report = engine.on_trigger(&TriggerSpec::Wake, utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired, vec!["wake-duty".to_string()]);
        assert_eq!(dispatcher.count(), 1);
        let report = engine.on_trigger(&TriggerSpec::MailboxDelivered, utc(2026, 7, 14, 9, 1, 0));
        assert_eq!(report.fired, vec!["mailbox-duty".to_string()]);
        assert_eq!(dispatcher.count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quiet_hours_skip_lands_in_skipped() {
        let dir = temp_state_dir("quiet");
        let state = dir.join(".state.json");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        // Window (0, 24) is quiet at every hour.
        let mut engine = engine_with(
            &[quiet_spec(
                "hushed-brief",
                (0, 24),
                ScheduleSpec::EveryMinutes(1),
            )],
            dispatcher.clone(),
            state.clone(),
        );
        engine.set_enabled(true);
        let report = engine.tick(utc(2026, 7, 14, 15, 0, 0));
        assert!(report.fired.is_empty());
        assert_eq!(
            report.skipped,
            vec![("hushed-brief".to_string(), "quiet hours (0,24)".to_string())]
        );
        assert_eq!(dispatcher.count(), 0);
        assert!(!state.exists(), "a skipped run must not advance last_run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_reload_prevents_refire() {
        let dir = temp_state_dir("reload");
        let state = dir.join(".state.json");
        let now = utc(2026, 7, 14, 9, 0, 0);
        {
            let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
            let mut engine = engine_with(
                &[scheduled_spec(
                    "brief-every-hour",
                    ScheduleSpec::EveryHours(1),
                )],
                dispatcher.clone(),
                state.clone(),
            );
            engine.set_enabled(true);
            assert_eq!(engine.tick(now).fired.len(), 1);
        }
        // A second engine over the same state file resumes the schedule.
        let dispatcher2 = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine2 = engine_with(
            &[scheduled_spec(
                "brief-every-hour",
                ScheduleSpec::EveryHours(1),
            )],
            dispatcher2.clone(),
            state.clone(),
        );
        engine2.set_enabled(true);
        let report = engine2.tick(now + chrono::Duration::minutes(1));
        assert!(report.fired.is_empty());
        assert_eq!(dispatcher2.count(), 0);
        // Due again once the full interval has elapsed since the persisted run.
        let report = engine2.tick(now + chrono::Duration::seconds(3601));
        assert_eq!(report.fired.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_starts_fresh() {
        let dir = temp_state_dir("corrupt");
        let state = dir.join(".state.json");
        std::fs::write(&state, "{not json at all").unwrap();
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[scheduled_spec(
                "brief-every-hour",
                ScheduleSpec::EveryHours(1),
            )],
            dispatcher.clone(),
            state.clone(),
        );
        engine.set_enabled(true);
        // Fresh state → due immediately despite the corrupt file.
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_then_tick_fires_queued_fixture_once() {
        let dir = temp_state_dir("queue-tick");
        let mut engine = engine_with(
            &[triggered_spec(
                "mailbox-duty",
                TriggerSpec::MailboxDelivered,
            )],
            std::sync::Arc::new(RecordingDispatcher::new()),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        let now = utc(2026, 7, 14, 9, 0, 0);
        let report = engine.tick(now);
        assert_eq!(report.fired, vec!["mailbox-duty".to_string()]);
        // The first tick drained the queue; the next tick fires nothing.
        let report = engine.tick(now + chrono::Duration::minutes(1));
        assert!(report.fired.is_empty());
    }

    #[test]
    fn queue_coalesces_duplicate_trigger_kinds() {
        // Regression (24D review I3): a burst of N mailbox deliveries must
        // run the triggered fixture ONCE per tick, not N times.
        let dir = temp_state_dir("queue-coalesce");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[
                triggered_spec("mailbox-duty", TriggerSpec::MailboxDelivered),
                triggered_spec("wake-duty", TriggerSpec::Wake),
            ],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired, vec!["mailbox-duty".to_string()]);
        assert_eq!(dispatcher.count(), 1);
        // A different trigger kind still queues alongside.
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        engine.queue_trigger(TriggerSpec::Wake, None);
        let report = engine.tick(utc(2026, 7, 14, 9, 1, 0));
        assert_eq!(report.fired.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_chain_fires_under_originating_chain() {
        // Issue #162 residual: a trigger queued with the producing run's
        // chain id must fire under THAT chain (a re-entry, visible to the
        // breaker), not a fresh one.
        let dir = temp_state_dir("queue-chain");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[triggered_spec(
                "mailbox-duty",
                TriggerSpec::MailboxDelivered,
            )],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        engine.queue_trigger(
            TriggerSpec::MailboxDelivered,
            Some("sched:brief:1700".to_string()),
        );
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired, vec!["mailbox-duty".to_string()]);
        assert_eq!(
            dispatcher.chains(),
            vec!["sched:brief:1700".to_string()],
            "the fire must re-enter the originating chain"
        );
        // No provenance (external mail): the fire starts a fresh chain.
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        let report = engine.tick(utc(2026, 7, 14, 9, 1, 0));
        assert_eq!(report.fired, vec!["mailbox-duty".to_string()]);
        let chains = dispatcher.chains();
        assert_eq!(chains.len(), 2);
        assert!(
            chains[1].starts_with("trig:mailbox_delivered:"),
            "unchained events must mint a fresh trigger chain, got {}",
            chains[1]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_coalesces_per_chain_and_distinct_chains_queue_alongside() {
        // Coalescing is per (trigger, chain): a burst from one source fires
        // once; a second source chain still gets its own fire so its loop
        // accounting is not conflated with the first.
        let dir = temp_state_dir("queue-chain-coalesce");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[triggered_spec(
                "mailbox-duty",
                TriggerSpec::MailboxDelivered,
            )],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        engine.queue_trigger(TriggerSpec::MailboxDelivered, Some("c1".to_string()));
        engine.queue_trigger(TriggerSpec::MailboxDelivered, Some("c1".to_string()));
        engine.queue_trigger(TriggerSpec::MailboxDelivered, Some("c2".to_string()));
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert_eq!(report.fired, vec!["mailbox-duty".to_string(); 3]);
        let chains = dispatcher.chains();
        assert_eq!(chains[0], "c1");
        assert_eq!(chains[1], "c2");
        assert!(chains[2].starts_with("trig:mailbox_delivered:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_chain_refires_trip_breaker_across_hops() {
        // Regression pin for the issue #162 failure mode: before chain
        // plumbing, every queued fire started a FRESH chain, so a
        // fixture→fixture loop could requeue forever without tripping. With
        // provenance, re-entries under one chain accumulate visits and the
        // breaker caps them at budget.max_hops.
        let dir = temp_state_dir("queue-chain-hops");
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
        let mut engine = engine_with(
            &[serde_json::from_value(serde_json::json!({
                "id": "loop-prone",
                "trigger": {"mailbox_delivered": {}},
                "template": "Triage.",
                "budget": {"max_hops": 2}
            }))
            .expect("valid spec")],
            dispatcher.clone(),
            dir.join(".state.json"),
        );
        engine.set_enabled(true);
        let now = utc(2026, 7, 14, 9, 0, 0);
        for hops in 0..2 {
            engine.queue_trigger(TriggerSpec::MailboxDelivered, Some("loop".to_string()));
            let report = engine.tick(now + chrono::Duration::minutes(hops));
            assert_eq!(report.fired, vec!["loop-prone".to_string()], "hop {hops}");
        }
        // The third re-entry under the same chain trips the breaker.
        engine.queue_trigger(TriggerSpec::MailboxDelivered, Some("loop".to_string()));
        let report = engine.tick(now + chrono::Duration::minutes(2));
        assert!(report.fired.is_empty());
        assert_eq!(
            report.skipped,
            vec![(
                "loop-prone".to_string(),
                "hop limit reached (chain loop)".to_string()
            )]
        );
        assert_eq!(dispatcher.count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_trigger_refuses_when_disabled() {
        let dir = temp_state_dir("queue-disabled");
        let mut engine = engine_with(
            &[triggered_spec(
                "mailbox-duty",
                TriggerSpec::MailboxDelivered,
            )],
            std::sync::Arc::new(RecordingDispatcher::new()),
            dir.join(".state.json"),
        );
        // Disabled: queue_trigger politely refuses the event.
        engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
        engine.set_enabled(true);
        let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
        assert!(report.fired.is_empty());
    }
}
