//! Throttled rejection journal tests (#1200), ported from `rejectionLog.test.ts`.

use super::*;
use std::sync::Mutex;

type Seam = (Arc<Mutex<u64>>, Arc<Mutex<Vec<String>>>, RejectionLog);

fn seam() -> Seam {
    let now_cell = Arc::new(Mutex::new(0u64));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let clock = {
        let cell = now_cell.clone();
        Arc::new(move || *cell.lock().unwrap_or_else(|error| error.into_inner()))
    };
    let warn = {
        let lines = lines.clone();
        Arc::new(move |message: &str| {
            lines
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(message.to_owned());
        })
    };
    let log = RejectionLog::with_clock(warn, clock, 60_000, 64);
    (now_cell, lines, log)
}

#[test]
fn loggable_sanitizes_client_text() {
    assert_eq!(loggable("hello\nworld", 20), "helloworld");
    assert_eq!(loggable("a\tb", 20), "ab");
    assert_eq!(loggable("abcdef", 3), "abc");
}

#[test]
fn repeats_collapse_into_a_suppressed_rollup() {
    let (now, lines, log) = seam();
    for _ in 0..5 {
        log.log("entry@ip", "[web-auth] refusal on entry from ip");
    }
    assert_eq!(lines.lock().expect("lock").len(), 1);

    *now.lock().expect("lock") = 60_000;
    log.log("entry@ip", "[web-auth] refusal on entry from ip");
    let lines = lines.lock().expect("lock");
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("(suppressed 4)"), "{lines:?}");
}

#[test]
fn distinct_keys_roll_up_at_capacity() {
    let now_cell = Arc::new(Mutex::new(0u64));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let clock = {
        let cell = now_cell.clone();
        Arc::new(move || *cell.lock().unwrap_or_else(|error| error.into_inner()))
    };
    let warn = {
        let lines = lines.clone();
        Arc::new(move |message: &str| {
            lines
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(message.to_owned());
        })
    };
    let log = RejectionLog::with_clock(warn, clock, 60_000, 2);
    log.log("a", "msg a");
    log.log("b", "msg b");
    log.log("c", "msg c");
    log.log("d", "msg d");
    *now_cell.lock().expect("lock") = 60_000;
    log.log("a", "msg a");

    let lines = lines.lock().expect("lock");
    assert!(
        lines
            .iter()
            .any(|line| line.contains("refusing more than 2 distinct values")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("distinct-value rollup (suppressed 1)")),
        "{lines:?}"
    );
}

#[test]
fn backwards_clock_counts_as_expired() {
    let (now, lines, log) = seam();
    *now.lock().expect("lock") = 5_000;
    log.log("key", "first");
    *now.lock().expect("lock") = 100; // NTP step back
    log.log("key", "second");
    assert_eq!(lines.lock().expect("lock").len(), 2);
}
