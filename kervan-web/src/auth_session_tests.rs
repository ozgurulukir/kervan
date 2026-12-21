//! Master-token loading and expiring HMAC session credential tests (#1230),
//! ported from `authSession.test.ts`.

use super::*;
use crate::auth_throttle::AuthThrottle;
use std::sync::OnceLock;

/// A literal here is a real hard-coded key to CodeQL, so the test master is
/// generated once at runtime and reused by every assertion.
fn master() -> &'static str {
    static TEST_MASTER: OnceLock<String> = OnceLock::new();
    TEST_MASTER.get_or_init(|| random_hex(16))
}

#[test]
fn runtime_test_master_is_strong_and_stable() {
    let first = master();
    assert!(assert_master_token_strength(first, "test").is_ok());
    assert_eq!(first, master());
}

#[test]
fn weak_master_tokens_fail_loudly() {
    assert!(assert_master_token_strength("short", "test").is_err());
    assert!(assert_master_token_strength("abcdefghijklmnopqrstuvwx yz", "test").is_err());
    assert!(assert_master_token_strength(&"a".repeat(32), "test").is_err());
    assert_eq!(
        assert_master_token_strength(master(), "test"),
        Ok(master().to_owned())
    );
}

#[test]
fn token_loading_precedence_and_empty_fallback() {
    assert_eq!(
        load_expected_token_with(Some(master()), Some("config-token-value-000000"), "fresh"),
        Ok(master().to_owned())
    );
    assert_eq!(
        load_expected_token_with(Some(""), Some(master()), "fresh"),
        Ok(master().to_owned())
    );
    assert_eq!(
        load_expected_token_with(None, None, "fresh"),
        Ok("fresh".to_owned())
    );
    assert!(load_expected_token_with(Some("weak"), Some(master()), "fresh").is_err());
}

#[test]
fn constant_time_validation_rejects_missing_and_wrong_tokens() {
    assert!(is_valid_token(Some(master()), master()));
    assert!(!is_valid_token(None, master()));
    assert!(!is_valid_token(
        Some("wrong-token-value-1234567890ab"),
        master()
    ));
    assert!(!is_valid_token(Some("short"), master()));
}

#[test]
fn random_hex_is_256_bits_of_lowercase_hex() {
    let token = random_hex(32);
    assert_eq!(token.len(), 64);
    assert!(token
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
}

#[test]
fn session_credential_verifies_until_expiry() {
    let credential = create_session_credential(master(), 1_000, 5_000, &"a".repeat(32));
    assert!(verify_session_credential(
        Some(&credential),
        master(),
        5_999
    ));
    assert!(!verify_session_credential(
        Some(&credential),
        master(),
        6_000
    ));
    assert!(!verify_session_credential(
        Some(&credential),
        &random_hex(16),
        2_000
    ));
}

#[test]
fn session_credential_rejects_tampering_and_master_token() {
    let credential = create_session_credential(master(), 1_000, 5_000, &"a".repeat(32));
    let mut tampered = credential.clone();
    let last = tampered.pop().expect("signature char");
    tampered.push(if last == 'a' { 'b' } else { 'a' });
    assert!(!verify_session_credential(Some(&tampered), master(), 2_000));
    // The permanent master token is never a valid session credential.
    assert!(!verify_session_credential(Some(master()), master(), 2_000));
    assert!(!verify_session_credential(None, master(), 2_000));
    assert!(!verify_session_credential(
        Some("v1.abc.deadbeef.sig"),
        master(),
        2_000
    ));
    assert!(!verify_session_credential(
        Some(&"x".repeat(300)),
        master(),
        2_000
    ));
}

#[test]
fn auth_gate_decides_master_and_session_credentials() {
    let gate = AuthGate::with_clock(
        master().to_owned(),
        Arc::new(AuthThrottle::new()),
        Arc::new(|| 2_000),
    );
    assert_eq!(
        gate.authorize(Some(master()), CredentialKind::Master, Some("master-ip")),
        AuthDecision::ALLOWED
    );
    let session = create_session_credential(master(), 1_000, 5_000, &"b".repeat(32));
    assert_eq!(
        gate.authorize(Some(&session), CredentialKind::Session, Some("session-ip")),
        AuthDecision::ALLOWED
    );
    let denied = gate.authorize(Some("bad"), CredentialKind::Master, Some("bad-ip"));
    assert_eq!(denied.status, Some(401));
    assert_eq!(denied.retry_after_ms, None);
}
