//! Host/Origin validation parity tests (#1230), ported from `origin.test.ts`.

use super::*;

#[test]
fn split_host_handles_ports_and_ipv6() {
    assert_eq!(split_host("localhost:8080"), ("localhost", "8080"));
    assert_eq!(split_host("[::1]:443"), ("::1", "443"));
    assert_eq!(split_host("example.com"), ("example.com", ""));
    assert_eq!(split_host("127.0.0.1:3000"), ("127.0.0.1", "3000"));
}

#[test]
fn loopback_hostname_recognizes_only_loopback_names() {
    for host in ["localhost", "LOCALHOST", "::1", "127.0.0.1", "127.1.2.3"] {
        assert!(is_loopback_hostname(host), "{host}");
    }
    for host in ["example.com", "128.0.0.1", "127.0.0", "127.0.0.1.2", ""] {
        assert!(!is_loopback_hostname(host), "{host}");
    }
}

#[test]
fn loopback_bind_requires_loopback_host_header() {
    assert!(!is_host_header_allowed(
        Some("evil.example"),
        Some("127.0.0.1")
    ));
    assert!(!is_host_header_allowed(None, Some("localhost")));
    assert!(is_host_header_allowed(
        Some("localhost:3000"),
        Some("127.0.0.1")
    ));
    assert!(is_host_header_allowed(Some("[::1]"), Some("localhost")));
}

#[test]
fn non_loopback_bind_accepts_any_host() {
    assert!(is_host_header_allowed(
        Some("evil.example"),
        Some("0.0.0.0")
    ));
    assert!(is_host_header_allowed(None, Some("0.0.0.0")));
    assert!(is_host_header_allowed(Some("evil.example"), None));
}

#[test]
fn origin_must_match_host_or_be_loopback() {
    assert!(is_origin_allowed(None, Some("localhost:3000")));
    assert!(is_origin_allowed(Some(""), Some("localhost:3000")));
    assert!(is_origin_allowed(
        Some("http://localhost:3000"),
        Some("localhost:3000")
    ));
    // Default ports normalize away the way `new URL()` does.
    assert!(is_origin_allowed(
        Some("https://localhost:443"),
        Some("localhost")
    ));
    // Two distinct loopback names still describe the same machine.
    assert!(is_origin_allowed(
        Some("http://127.0.0.1:3000"),
        Some("localhost:3000")
    ));
    assert!(!is_origin_allowed(
        Some("https://evil.example"),
        Some("localhost")
    ));
    assert!(!is_origin_allowed(
        Some("http://localhost:3001"),
        Some("localhost:3000")
    ));
    assert!(!is_origin_allowed(Some("http://localhost"), None));
    assert!(!is_origin_allowed(
        Some("ftp://localhost"),
        Some("localhost")
    ));
}
