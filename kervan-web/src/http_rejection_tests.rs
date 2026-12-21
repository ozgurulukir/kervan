//! HTTP refusal response tests (#1200), ported from `httpRejection1200.test.ts`.

use super::*;
use std::sync::{Arc, Mutex};

fn captured_log() -> (Arc<Mutex<Vec<String>>>, RejectionLog) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let log = RejectionLog::new(move |message| {
        sink.lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(message.to_owned());
    });
    (lines, log)
}

#[test]
fn unauthorized_refusal_carries_security_headers() {
    let (lines, log) = captured_log();
    let decision = AuthDecision {
        ok: false,
        status: Some(401),
        retry_after_ms: None,
    };
    let result = create_http_refusal(&log, &decision, "/api/auth", "probe@ip", Some("1.2.3.4"));
    assert_eq!(result.status, 401);
    assert!(result.body.starts_with("Unauthorized"));
    assert!(result.headers.iter().any(|(name, value)| {
        name == "Content-Security-Policy" && value.contains("script-src 'self'")
    }));
    assert!(result.headers.iter().all(|(name, _)| name != "Retry-After"));
    assert!(lines.lock().expect("lock")[0].contains("401 refusal"));
}

#[test]
fn throttled_refusal_adds_rounded_retry_after() {
    let (lines, log) = captured_log();
    let decision = AuthDecision {
        ok: false,
        status: Some(429),
        retry_after_ms: Some(1_500),
    };
    let result = create_http_refusal(&log, &decision, "entry", "key", Some("1.2.3.4"));
    assert_eq!(result.status, 429);
    assert!(result.body.starts_with("Too Many Requests"));
    let retry_after = result
        .headers
        .iter()
        .find(|(name, _)| name == "Retry-After")
        .map(|(_, value)| value.as_str());
    assert_eq!(retry_after, Some("2"));
    assert!(lines.lock().expect("lock")[0].contains("(throttled)"));
}
