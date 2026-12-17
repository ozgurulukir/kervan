use super::super::spec::ScheduleSpec;
use super::hop::CHAIN_MAP_SOFT_CAP;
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

// ── Issue #418: corrupt / torn run state must not re-fire every schedule ──

/// A corrupt `.state.json` is quarantined (`.corrupt` backup) and schedule
/// fires are SKIPPED, not replayed from an empty last-run map.
#[test]
fn corrupt_state_quarantines_schedule_fires() {
    let dir = temp_state_dir("corrupt");
    let state = dir.join(".state.json");
    std::fs::write(&state, "{ not valid json !!").expect("write corrupt state");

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
    assert!(
        report.fired.is_empty(),
        "unknown last-run state must not re-fire schedules, got {:?}",
        report.fired
    );
    assert_eq!(dispatcher.count(), 0);
    assert_eq!(report.skipped.len(), 1);
    assert!(report.skipped[0].1.contains("quarantined"));
    // The corrupt bytes survive in the quarantine backup for diagnosis.
    let backup = dir.join(".state.json.corrupt");
    assert!(backup.exists(), "corrupt state must be quarantined");
    assert!(std::fs::read_to_string(&backup)
        .expect("backup readable")
        .contains("not valid json"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An event-triggered fire still runs while quarantined and its persist
/// heals the state — the next tick fires due schedules again.
#[test]
fn event_fire_heals_quarantined_state() {
    let dir = temp_state_dir("heal");
    let state = dir.join(".state.json");
    std::fs::write(&state, "definitely not json").expect("write corrupt state");

    let dispatcher = std::sync::Arc::new(RecordingDispatcher::new());
    let mut engine = engine_with(
        &[
            scheduled_spec("brief-every-hour", ScheduleSpec::EveryHours(1)),
            triggered_spec("mailbox-duty", TriggerSpec::MailboxDelivered),
        ],
        dispatcher.clone(),
        state.clone(),
    );
    engine.set_enabled(true);
    engine.queue_trigger(TriggerSpec::MailboxDelivered, None);
    let now = utc(2026, 7, 14, 9, 0, 0);

    // Tick 1: schedule quarantined, event trigger still fires and rewrites
    // the state file.
    let report1 = engine.tick(now);
    assert!(report1.fired.contains(&"mailbox-duty".to_string()));
    assert!(report1
        .skipped
        .iter()
        .any(|(id, reason)| id == "brief-every-hour" && reason.contains("quarantined")));

    // Tick 2: state file is valid again, schedule fires normally.
    let report2 = engine.tick(now + chrono::Duration::hours(2));
    assert_eq!(report2.fired, vec!["brief-every-hour".to_string()]);
    assert!(report2.skipped.is_empty());
    let body = std::fs::read_to_string(&state).expect("state rewritten");
    assert!(body.contains("brief-every-hour"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A valid state file written through the atomic path loads normally —
/// the persisted last-run suppresses an early re-fire.
#[test]
fn persisted_state_still_suppresses_refire_after_atomic_write() {
    let dir = temp_state_dir("atomic-persist");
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
    assert_eq!(engine.tick(now).fired, vec!["brief-every-hour".to_string()]);
    assert_eq!(
        engine.tick(now + chrono::Duration::minutes(30)).fired.len(),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

struct PanickingDispatcher;

impl FixtureDispatcher for PanickingDispatcher {
    fn dispatch(
        &self,
        _spec: &FixtureSpec,
        _rendered_prompt: String,
        _run_id: &str,
        _chain: &str,
    ) -> super::super::render::FixtureRunOutcome {
        panic!("simulated dispatch boom");
    }
}

/// Regression for #710: a panicking dispatcher must not drop `fixture.run.end`.
/// `fire()` catches the unwind and emits a terminal `fixture.run.end` with
/// `ok: false` and the panic summary.
#[test]
fn panicking_dispatcher_still_emits_fixture_run_end_with_ok_false() {
    let dir = temp_state_dir("panic-dispatch");
    let state = dir.join(".state.json");
    let sink = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut engine = engine_with(
        &[scheduled_spec("panic-fixture", ScheduleSpec::EveryHours(1))],
        std::sync::Arc::new(PanickingDispatcher),
        state.clone(),
    )
    .with_feed_sink(sink.clone());
    engine.set_enabled(true);

    let report = engine.tick(utc(2026, 7, 14, 9, 0, 0));
    assert_eq!(report.fired, vec!["panic-fixture".to_string()]);

    let events = sink.lock().expect("feed sink").clone();
    assert_eq!(events.len(), 2, "expected start + terminal end events");
    assert_eq!(events[0].kind, EventKind::FixtureRunStart);
    assert_eq!(events[1].kind, EventKind::FixtureRunEnd);
    let ok = events[1]
        .extra
        .iter()
        .find(|(k, _)| k == "ok")
        .map(|(_, v)| v);
    assert_eq!(ok, Some(&serde_json::Value::Bool(false)));
    let summary = events[1]
        .extra
        .iter()
        .find(|(k, _)| k == "summary")
        .and_then(|(_, v)| v.as_str())
        .expect("summary extra");
    assert!(
        summary.contains("dispatcher panicked: simulated dispatch boom"),
        "unexpected summary: {summary}"
    );
    // #1186: a caught panic is a failed run, so it leaves `last_run` empty
    // and the schedule can retry on the next tick.
    assert!(engine.last_run.is_empty());
    assert!(
        !state.exists(),
        "a panicked dispatch must not persist advance state"
    );
    let retry = engine.tick(utc(2026, 7, 14, 9, 1, 0));
    assert_eq!(retry.fired, vec!["panic-fixture".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dispatcher that really ran but reported failure: it must be visible in
/// `fired` (a dispatch happened) without consuming the schedule slot (#1186).
struct FailingDispatcher;

impl FixtureDispatcher for FailingDispatcher {
    fn dispatch(
        &self,
        _spec: &FixtureSpec,
        _rendered_prompt: String,
        _run_id: &str,
        _chain: &str,
    ) -> super::super::render::FixtureRunOutcome {
        super::super::render::FixtureRunOutcome {
            ok: false,
            tokens_used: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            summary: "dispatch failed".to_string(),
        }
    }
}

#[test]
fn failed_run_does_not_advance_schedule_state() {
    let dir = temp_state_dir("failed-schedule");
    let state = dir.join(".state.json");
    let dispatcher = std::sync::Arc::new(FailingDispatcher);
    let mut engine = engine_with(
        &[scheduled_spec("flaky-brief", ScheduleSpec::EveryHours(1))],
        dispatcher.clone(),
        state.clone(),
    );
    engine.set_enabled(true);
    let now = utc(2026, 7, 14, 9, 0, 0);
    let first = engine.tick(now);
    assert_eq!(first.fired, vec!["flaky-brief".to_string()]);
    assert!(
        engine.last_run.is_empty(),
        "a failed run must not record a last_run instant"
    );
    assert!(
        !state.exists(),
        "no successful run means no state to persist"
    );

    // One minute later the fixture is still due — the failed run did not
    // eat the schedule slot.
    let retry = engine.tick(now + chrono::Duration::minutes(1));
    assert_eq!(retry.fired, vec!["flaky-brief".to_string()]);
    assert!(engine.last_run.is_empty());
    assert!(!state.exists());
    let _ = std::fs::remove_dir_all(&dir);
}
