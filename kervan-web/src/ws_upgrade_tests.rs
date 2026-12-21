//! Tests for the WebSocket upgrade gate.

use super::{
    admit_upgrade, extract_upgrade_token, redact_url, UpgradeRequest, UpgradeTokenKind,
    DEFAULT_MAX_CLIENTS,
};
use crate::auth_session::{create_session_credential, random_hex, AuthGate, SESSION_TTL_MS};
use crate::rejection_log::RejectionLog;
use std::sync::{Arc, Mutex, OnceLock};

/// A literal here is a real hard-coded key to CodeQL, so the test master is
/// generated once at runtime and reused by every assertion.
fn token() -> &'static str {
    static TEST_TOKEN: OnceLock<String> = OnceLock::new();
    TEST_TOKEN.get_or_init(|| random_hex(16))
}

#[test]
fn upgrade_test_token_is_runtime_generated_and_stable() {
    let first = token();
    assert_eq!(first.len(), 32);
    assert!(first
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    assert!(crate::auth_session::assert_master_token_strength(first, "test").is_ok());
    assert_eq!(first, token());
}

fn request<'a>(token: Option<&'a str>, cookie: Option<&'a str>) -> UpgradeRequest<'a> {
    UpgradeRequest {
        host: Some("127.0.0.1:4200"),
        origin: Some("http://127.0.0.1:4200"),
        bound_host: Some("127.0.0.1"),
        url_valid: true,
        query_token: token,
        authorization: None,
        x_kervan_token: None,
        websocket_protocol: None,
        cookie,
        remote_address: Some("127.0.0.1"),
        client_count: 0,
    }
}

#[test]
fn token_precedence_favors_master_and_empty_query_falls_through() {
    let session = create_session_credential(
        token(),
        auth_session_now(),
        SESSION_TTL_MS,
        "a".repeat(32).as_str(),
    );
    let cookie = format!("kervan_web_token={session}");
    assert_eq!(
        extract_upgrade_token(None, None, None, None, Some(&cookie)).1,
        UpgradeTokenKind::Session
    );
    assert_eq!(
        extract_upgrade_token(Some("master"), None, None, None, Some(&cookie)).1,
        UpgradeTokenKind::Master
    );
    assert_eq!(
        extract_upgrade_token(Some(""), None, None, None, Some(&cookie)).0,
        Some(session)
    );
    assert_eq!(
        extract_upgrade_token(None, Some("Bearer bearer-token"), None, None, None)
            .0
            .as_deref(),
        Some("bearer-token")
    );
    assert_eq!(
        extract_upgrade_token(None, None, Some("header"), None, None)
            .0
            .as_deref(),
        Some("header")
    );
    assert_eq!(
        extract_upgrade_token(None, None, None, Some("protocol"), None)
            .0
            .as_deref(),
        Some("protocol")
    );
}

fn auth_session_now() -> u64 {
    crate::auth_session::now_ms()
}

#[test]
fn admission_accepts_master_and_cookie_but_rejects_cross_origin_and_host() {
    let gate = AuthGate::new(token().to_owned());
    assert!(admit_upgrade(
        &request(Some(token()), None),
        &gate,
        None,
        DEFAULT_MAX_CLIENTS
    )
    .is_ok());
    let session =
        create_session_credential(token(), auth_session_now(), SESSION_TTL_MS, &"b".repeat(32));
    let cookie = format!("kervan_web_token={session}");
    assert!(admit_upgrade(
        &request(None, Some(&cookie)),
        &gate,
        None,
        DEFAULT_MAX_CLIENTS
    )
    .is_ok());
    // A raw master token in a cookie is not a session credential.
    let raw = format!("kervan_web_token={}", token());
    assert_eq!(
        admit_upgrade(&request(None, Some(&raw)), &gate, None, DEFAULT_MAX_CLIENTS)
            .unwrap_err()
            .status,
        401
    );

    let mut bad_origin = request(Some(token()), None);
    bad_origin.origin = Some("https://evil.example");
    assert_eq!(
        admit_upgrade(&bad_origin, &gate, None, DEFAULT_MAX_CLIENTS)
            .unwrap_err()
            .status,
        403
    );
    let mut bad_host = request(Some(token()), None);
    bad_host.host = Some("evil.example:4200");
    assert_eq!(
        admit_upgrade(&bad_host, &gate, None, DEFAULT_MAX_CLIENTS)
            .unwrap_err()
            .status,
        403
    );
    let mut malformed = request(Some(token()), None);
    malformed.url_valid = false;
    assert_eq!(
        admit_upgrade(&malformed, &gate, None, DEFAULT_MAX_CLIENTS)
            .unwrap_err()
            .status,
        400
    );
}

#[test]
fn wrong_token_guesses_collapse_into_one_throttled_journal_line() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    let log = RejectionLog::with_clock(
        Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_owned())),
        Arc::new(|| 0),
        60_000,
        64,
    );
    let gate = AuthGate::new(token().to_owned());
    for _ in 0..5 {
        let status = admit_upgrade(
            &request(Some("wrong"), None),
            &gate,
            Some(&log),
            DEFAULT_MAX_CLIENTS,
        )
        .unwrap_err()
        .status;
        assert!(status == 401 || status == 429, "unexpected {status}");
    }
    assert_eq!(lines.lock().unwrap().len(), 1);
}

#[test]
fn the_client_limit_is_enforced_and_urls_are_redacted() {
    let gate = AuthGate::new(token().to_owned());
    let mut full = request(Some(token()), None);
    full.client_count = DEFAULT_MAX_CLIENTS;
    assert_eq!(
        admit_upgrade(&full, &gate, None, DEFAULT_MAX_CLIENTS)
            .unwrap_err()
            .status,
        429
    );
    assert_eq!(
        redact_url("/?token=secret&cwd=/work"),
        "/?token=[REDACTED]&cwd=/work"
    );
    assert_eq!(redact_url("/?x=1"), "/?x=1");
}
