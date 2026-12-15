use super::*;

fn delta(delta: serde_json::Value) -> ApiStreamEvent {
    ApiStreamEvent::ContentBlockDelta { index: 0, delta }
}

#[test]
fn token_detection_distinguishes_content_from_metadata() {
    assert!(!event_carries_token(&ApiStreamEvent::Ping));
    assert!(!event_carries_token(&delta(serde_json::json!({
        "type": "text_delta", "text": ""
    }))));
    assert!(event_carries_token(&delta(serde_json::json!({
        "type": "text_delta", "text": "hi"
    }))));
    assert!(event_carries_token(&delta(serde_json::json!({
        "type": "thinking_delta", "thinking": "plan"
    }))));
    assert!(event_carries_token(&delta(serde_json::json!({
        "type": "thinking_delta",
        "reasoning_details": [{"data": "encrypted"}]
    }))));
    assert!(event_carries_token(&delta(serde_json::json!({
        "type": "input_json_delta", "partial_json": "{\"path\":"
    }))));
    assert!(event_carries_token(&ApiStreamEvent::ContentBlockStart {
        index: 0,
        content_block: serde_json::json!({"type": "text", "text": "seed"}),
    }));
    assert!(!event_carries_token(&ApiStreamEvent::ContentBlockStart {
        index: 0,
        content_block: serde_json::json!({"type": "text"}),
    }));
}

#[test]
fn timing_captures_first_token_once_and_counts_events() {
    let start = Instant::now();
    let mut timing = StreamTiming::start(start);
    timing.record_event(&ApiStreamEvent::Ping);
    assert_eq!(timing.events_seen, 1);
    assert!(timing.first_token_ms.is_none());
    timing.record_event(&delta(serde_json::json!({
        "type": "text_delta", "text": "hello"
    })));
    assert_eq!(timing.events_seen, 2);
    assert!(timing.first_token_ms.is_some());
    let first = timing.first_token_ms;
    timing.record_event(&delta(serde_json::json!({
        "type": "text_delta", "text": " world"
    })));
    assert_eq!(timing.first_token_ms, first, "TTFT is never overwritten");
}

#[test]
fn watchdog_distinguishes_phases_and_warns_once() {
    let now = Instant::now();
    let timeout = Duration::from_secs(300);
    let mut timing = StreamTiming::start(now);
    let mut watchdog = StreamWatchdog::new(timeout, now);
    // Threshold is capped at 30s for a 300s ceiling.
    assert_eq!(
        watchdog.next_deadline(&timing),
        Some(now + Duration::from_secs(30))
    );
    assert_eq!(watchdog.check(now + Duration::from_secs(29), &timing), None);
    assert_eq!(
        watchdog.check(now + Duration::from_secs(30), &timing),
        Some(WatchdogPhase::NoBytes)
    );
    assert_eq!(watchdog.next_deadline(&timing), None, "no_bytes warns once");

    // Events flow, still no token: the next phase warns immediately.
    timing.record_event(&ApiStreamEvent::Ping);
    assert_eq!(
        watchdog.check(now + Duration::from_secs(31), &timing),
        Some(WatchdogPhase::EventsWithoutToken)
    );
    assert_eq!(
        watchdog.check(now + Duration::from_secs(32), &timing),
        None,
        "events_without_token warns once"
    );

    // Token arrives, then body idles past the 60s slow-body threshold.
    timing.record_event(&delta(serde_json::json!({
        "type": "text_delta", "text": "hello"
    })));
    watchdog.observe_event(now + Duration::from_secs(32));
    assert_eq!(
        watchdog.check(now + Duration::from_secs(91), &timing),
        None,
        "59s idle is still within the slow-body threshold"
    );
    assert_eq!(
        watchdog.check(now + Duration::from_secs(92), &timing),
        Some(WatchdogPhase::SlowBody)
    );
    assert_eq!(
        watchdog.check(now + Duration::from_secs(200), &timing),
        None,
        "slow_body warns once"
    );
}

#[test]
fn short_timeouts_scale_watchdog_thresholds_down() {
    let now = Instant::now();
    let timing = StreamTiming::start(now);
    let watchdog = StreamWatchdog::new(Duration::from_secs(2), now);
    assert_eq!(
        watchdog.next_deadline(&timing),
        Some(now + Duration::from_secs(2))
    );
    assert_eq!(timeout_phase(&timing), WatchdogPhase::NoBytes);
    let mut with_event = StreamTiming::start(now);
    with_event.record_event(&ApiStreamEvent::Ping);
    assert_eq!(
        timeout_phase(&with_event),
        WatchdogPhase::EventsWithoutToken
    );
    let mut with_token = timing;
    with_token.record_event(&delta(serde_json::json!({
        "type": "text_delta", "text": "x"
    })));
    assert_eq!(timeout_phase(&with_token), WatchdogPhase::SlowBody);
}

#[test]
fn watchdog_anchors_to_attempt_start_while_ttft_uses_turn_start() {
    let now = Instant::now();
    let turn_start = now - Duration::from_secs(120);
    let mut timing = StreamTiming::start_attempt(turn_start, now);
    let mut watchdog = StreamWatchdog::new(Duration::from_secs(300), now);
    assert_eq!(
        watchdog.next_deadline(&timing),
        Some(now + Duration::from_secs(30)),
        "no_first_token deadline is relative to this attempt, not the turn"
    );
    assert_eq!(
        watchdog.check(now + Duration::from_secs(1), &timing),
        None,
        "a fresh retry attempt must not warn immediately"
    );
    timing.record_event(&delta(serde_json::json!({
        "type": "text_delta", "text": "late"
    })));
    assert!(
        timing.first_token_ms.unwrap() >= 120_000,
        "TTFT remains anchored to the turn's first request: {:?}",
        timing.first_token_ms
    );
}
