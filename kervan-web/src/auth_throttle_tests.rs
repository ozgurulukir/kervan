//! Per-client auth failure throttling tests (#1230), ported from
//! `authThrottle.test.ts`. An injected clock proves the schedule without sleep.

use super::*;
use std::sync::Mutex;

fn options() -> AuthThrottleOptions {
    AuthThrottleOptions {
        base_delay_ms: 1_000,
        max_delay_ms: 10_000,
        lockout_after: 3,
        lockout_ms: 60_000,
        capacity: 2,
    }
}

#[test]
fn failures_escalate_to_a_long_lockout() {
    let throttle = AuthThrottle::with_clock(options(), Arc::new(|| 0));
    assert!(throttle.admit(Some("ip"), Some(500)).allowed);

    throttle.record_failure(Some("ip"), Some(0));
    let first = throttle.admit(Some("ip"), Some(500));
    assert!(!first.allowed);
    assert_eq!(first.retry_after_ms, 500);

    assert!(throttle.admit(Some("ip"), Some(1_000)).allowed);
    throttle.record_failure(Some("ip"), Some(1_000)); // failures=2, delay=2000
    throttle.record_failure(Some("ip"), Some(3_000)); // failures=3 -> lockout
    let locked = throttle.admit(Some("ip"), Some(40_000));
    assert!(!locked.allowed);
    assert_eq!(locked.retry_after_ms, 23_000);

    throttle.record_success(Some("ip"));
    assert!(throttle.admit(Some("ip"), Some(40_000)).allowed);
}

#[test]
fn delay_is_capped_before_lockout() {
    let mut opts = options();
    opts.lockout_after = u32::MAX;
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));
    for failure in 0..8 {
        throttle.record_failure(Some("ip"), Some(failure * 100_000));
    }
    let decision = throttle.admit(Some("ip"), Some(700_000));
    assert_eq!(decision.retry_after_ms, 10_000);
}

#[test]
fn distinct_client_flood_is_bounded() {
    let throttle = AuthThrottle::with_clock(options(), Arc::new(|| 0));
    throttle.record_failure(Some("a"), Some(0));
    throttle.record_failure(Some("b"), Some(1));
    throttle.record_failure(Some("c"), Some(2));
    assert!(throttle.size() <= 2);
    // The least-recently-seen client ("a") was evicted first.
    assert!(throttle.admit(Some("a"), Some(3)).allowed);
    assert!(!throttle.admit(Some("c"), Some(3)).allowed);
}

#[test]
fn default_clock_is_used_when_time_is_not_injected() {
    let clock: Arc<Mutex<u64>> = Arc::new(Mutex::new(0));
    let reader = {
        let clock = clock.clone();
        Arc::new(move || *clock.lock().unwrap_or_else(|error| error.into_inner()))
    };
    let throttle = AuthThrottle::with_clock(options(), reader);
    *clock.lock().expect("lock") = 5_000;
    throttle.record_failure(Some("ip"), None);
    let decision = throttle.admit(Some("ip"), None);
    assert_eq!(decision.retry_after_ms, 1_000);
}
