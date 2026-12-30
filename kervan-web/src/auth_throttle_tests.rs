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

fn assert_state_in_sync(throttle: &AuthThrottle) {
    let state = throttle.state.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(state.records.len(), state.lru.len());
}

#[test]
fn flood_beyond_default_capacity_evicts_least_recently_seen() {
    let opts = AuthThrottleOptions {
        base_delay_ms: 10_000,
        max_delay_ms: 30_000,
        lockout_after: 8,
        lockout_ms: 60_000,
        capacity: 512,
    };
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));
    for i in 0..1_024u64 {
        let key = format!("client-{i}");
        throttle.record_failure(Some(&key), Some(i));
    }
    assert_eq!(throttle.size(), 512);
    assert_state_in_sync(&throttle);
    for i in 0..512u64 {
        let key = format!("client-{i}");
        assert!(throttle.admit(Some(&key), Some(1_024)).allowed);
    }
    for i in 512..1_024u64 {
        let key = format!("client-{i}");
        assert!(!throttle.admit(Some(&key), Some(1_024)).allowed);
    }
}

#[test]
fn equal_timestamp_ties_break_deterministically_on_key() {
    let throttle = AuthThrottle::with_clock(options(), Arc::new(|| 0));
    throttle.record_failure(Some("b"), Some(10));
    throttle.record_failure(Some("a"), Some(10));
    throttle.record_failure(Some("c"), Some(10));
    assert_eq!(throttle.size(), 2);
    assert_state_in_sync(&throttle);
    // "a" sorts before "b" and "c" on equal timestamps, so "a" is evicted.
    assert!(throttle.admit(Some("a"), Some(11)).allowed);
    assert!(!throttle.admit(Some("b"), Some(11)).allowed);
    assert!(!throttle.admit(Some("c"), Some(11)).allowed);
}

#[test]
fn updating_existing_client_refreshes_recency() {
    let mut opts = options();
    opts.lockout_after = 10;
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));
    throttle.record_failure(Some("a"), Some(0));
    throttle.record_failure(Some("b"), Some(1));
    // Refresh "a" so "b" becomes least recently seen.
    throttle.record_failure(Some("a"), Some(2));
    throttle.record_failure(Some("c"), Some(3));
    assert_eq!(throttle.size(), 2);
    assert_state_in_sync(&throttle);
    assert!(throttle.admit(Some("b"), Some(4)).allowed);
    assert!(!throttle.admit(Some("a"), Some(4)).allowed);
    assert!(!throttle.admit(Some("c"), Some(4)).allowed);
}

#[test]
fn record_success_keeps_records_and_lru_in_sync() {
    let mut opts = options();
    opts.capacity = 3;
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));
    throttle.record_failure(Some("a"), Some(0));
    throttle.record_failure(Some("b"), Some(1));
    throttle.record_failure(Some("c"), Some(2));
    throttle.record_success(Some("b"));
    assert_eq!(throttle.size(), 2);
    assert_state_in_sync(&throttle);
    throttle.record_failure(Some("d"), Some(3));
    assert_eq!(throttle.size(), 3);
    assert!(!throttle.admit(Some("a"), Some(4)).allowed);
    throttle.record_failure(Some("e"), Some(4));
    assert_eq!(throttle.size(), 3);
    assert!(throttle.admit(Some("a"), Some(5)).allowed);
    assert_state_in_sync(&throttle);
}

#[test]
fn zero_capacity_evicts_every_record_and_fails_open() {
    let mut opts = options();
    opts.capacity = 0;
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));

    throttle.record_failure(Some("a"), Some(0));
    throttle.record_failure(Some("a"), Some(0));
    throttle.record_failure(Some("b"), Some(1));
    assert_eq!(throttle.size(), 0);
    assert_state_in_sync(&throttle);
    assert!(throttle.admit(Some("a"), Some(1)).allowed);
    assert!(throttle.admit(Some("b"), Some(1)).allowed);
    assert!(throttle.admit(None, Some(1)).allowed);

    throttle.record_success(Some("a"));
    assert_eq!(throttle.size(), 0);
    assert_state_in_sync(&throttle);
}

#[test]
fn same_key_same_timestamp_increments_failures_without_duplicate_lru() {
    let mut opts = options();
    opts.capacity = 3;
    let throttle = AuthThrottle::with_clock(opts, Arc::new(|| 0));

    throttle.record_failure(Some("ip"), Some(10));
    throttle.record_failure(Some("ip"), Some(10)); // failures=2, delay=2000
    assert_eq!(throttle.size(), 1);
    assert_state_in_sync(&throttle);
    let blocked = throttle.admit(Some("ip"), Some(11));
    assert!(!blocked.allowed);
    assert_eq!(blocked.retry_after_ms, 1_999);
    assert!(throttle.admit(Some("ip"), Some(12_000)).allowed);

    // Third failure at the same timestamp hits the long lockout.
    throttle.record_failure(Some("ip"), Some(10));
    assert_eq!(throttle.size(), 1);
    assert_state_in_sync(&throttle);
    assert_eq!(
        throttle.admit(Some("ip"), Some(12_000)).retry_after_ms,
        48_010
    );
}

#[test]
fn concurrent_failure_flood_preserves_capacity_and_lru_sync() {
    use std::sync::Barrier;

    let mut opts = options();
    opts.capacity = 16;
    let throttle = Arc::new(AuthThrottle::with_clock(opts, Arc::new(|| 0)));
    let barrier = &Barrier::new(8);

    std::thread::scope(|scope| {
        for worker in 0..8u64 {
            let (throttle, barrier) = (throttle.clone(), barrier);
            scope.spawn(move || {
                barrier.wait();
                for i in 0..20u64 {
                    let key = format!("w{worker}-{i}");
                    throttle.record_failure(Some(&key), Some(worker * 20 + i));
                }
            });
        }
    });
    assert_eq!(throttle.size(), 16);
    assert_state_in_sync(&throttle);
}
