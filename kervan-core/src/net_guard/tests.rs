//! Tests for the SSRF guard: range classification, URL validation, and the
//! redirect re-validation loop (exercised through an injected transport).

use super::transport::{content_length_over, push_chunk};
use super::*;
use std::future::Future;
use std::net::Ipv4Addr;

#[test]
fn forbidden_ipv4_ranges() {
    for ip in [
        "0.0.0.0",
        "0.1.2.3",
        "127.0.0.1",
        "127.8.8.8",
        "10.0.0.5",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "100.127.255.255",
        "192.0.0.1",
        "192.0.2.9",
        "198.18.0.1",
        "198.51.100.7",
        "203.0.113.5",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
    ] {
        let ip: Ipv4Addr = ip.parse().unwrap();
        assert!(is_forbidden_ip(IpAddr::V4(ip)), "{} must be forbidden", ip);
    }
}

#[test]
fn public_ipv4_allowed() {
    for ip in [
        "8.8.8.8",
        "1.1.1.1",
        "93.184.216.34",
        "172.32.0.1",
        "100.128.0.1",
        "198.20.0.1",
        "203.0.114.1",
        "192.0.3.1",
    ] {
        let ip: Ipv4Addr = ip.parse().unwrap();
        assert!(!is_forbidden_ip(IpAddr::V4(ip)), "{} must be allowed", ip);
    }
}

#[test]
fn forbidden_ipv6_ranges() {
    for ip in [
        "::1",
        "::",
        "fe80::1",
        "fec0::1",
        "fc00::1",
        "fd12::1",
        "ff02::1",
        "2001:db8::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
    ] {
        let ip: IpAddr = ip.parse().unwrap();
        assert!(is_forbidden_ip(ip), "{} must be forbidden", ip);
    }
}

#[test]
fn public_ipv6_allowed() {
    for ip in ["2606:4700::1111", "2001:4860:4860::8888", "2a02::1"] {
        let ip: IpAddr = ip.parse().unwrap();
        assert!(!is_forbidden_ip(ip), "{} must be allowed", ip);
    }
}

// ── Transition prefixes wrapping an IPv4 address (#408) ──

#[test]
fn transition_prefixes_wrapping_forbidden_ipv4_are_rejected() {
    for ip in [
        "2002:7f00:1::",       // 6to4 wrapping 127.0.0.1
        "2002:a9fe:a9fe::",    // 6to4 wrapping 169.254.169.254
        "64:ff9b::7f00:1",     // NAT64 wrapping 127.0.0.1
        "64:ff9b::a9fe:a9fe",  // NAT64 wrapping 169.254.169.254 (metadata)
        "64:ff9b:1::7f00:1",   // RFC 8215 local-use NAT64 → 127.0.0.1
        "64:ff9b:1::c0a8:101", // RFC 8215 local-use NAT64 → 192.168.1.1
        "2001:0::1",           // Teredo 2001:0::/32
        "2001:0:1234:5678::1", // Teredo, full /32 spread
    ] {
        let ip: IpAddr = ip.parse().unwrap();
        assert!(is_forbidden_ip(ip), "{} must be forbidden", ip);
    }
}

#[test]
fn transition_prefixes_wrapping_public_ipv4_classify_the_inner_address() {
    // Inner 8.8.8.8 is public → the wrapped form is allowed too.
    assert!(!is_forbidden_ip("2002:808:808::".parse().unwrap()));
    assert!(!is_forbidden_ip("64:ff9b::808:808".parse().unwrap()));
}

#[test]
fn ipv4_mapped_hex_form_classifies_the_inner_address() {
    // Hex spelling of ::ffff:127.0.0.1 — the mapped unwrap must fire
    // regardless of how the address was written.
    assert!(is_forbidden_ip("::ffff:7f00:1".parse().unwrap()));
}

#[tokio::test]
async fn rejects_non_http_schemes_and_credentials() {
    // No network: these fail on URL parts alone.
    assert!(resolve_target("file:///etc/passwd").await.is_err());
    assert!(resolve_target("ftp://example.com/x").await.is_err());
    assert!(resolve_target("http://user:pass@example.com/")
        .await
        .is_err());
}

#[tokio::test]
async fn rejects_forbidden_ip_literals() {
    // Literal hosts fail on classification without any DNS round-trip.
    for url in [
        "http://127.0.0.1:8080/x",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::1]:9000/",
        "http://192.168.1.10/admin",
    ] {
        assert!(
            resolve_target(url).await.is_err(),
            "{} must be rejected",
            url
        );
    }
}

#[tokio::test]
async fn rejects_forbidden_ipv6_literal_by_classification() {
    // Regression guard for the bracket fix: the [::1] literal must reach the
    // classifier, not die as an unresolvable bracketed DNS name. Prove it by
    // asserting the error mentions the forbidden address, not DNS failure.
    let err = resolve_target("http://[::1]:9000/").await.unwrap_err();
    assert!(
        err.contains("forbidden"),
        "expected classification error, got: {err}"
    );
}

#[tokio::test]
async fn accepts_public_ip_and_ipv6_literals() {
    // Validation only — no request is sent.
    assert!(resolve_target("http://8.8.8.8/dns-query").await.is_ok());
    // IPv6 literals were previously rejected for the wrong reason (the
    // bracketed host fell through to DNS); this pins the classification path.
    assert!(resolve_target("http://[2606:4700::1111]/").await.is_ok());
}

#[tokio::test]
async fn rejects_localhost_dns() {
    // `localhost` resolves to loopback on any sane host — hermetic.
    assert!(resolve_target("http://localhost:8080/x").await.is_err());
}

// ── Redirect loop (canned transport) ──

/// Canned transport serving scripted hops; panics if polled past the script.
struct ScriptedTransport {
    hops: std::sync::Mutex<Vec<HopResponse>>,
}

impl HopTransport for ScriptedTransport {
    fn fetch(
        &self,
        _target: &GuardedTarget,
    ) -> impl Future<Output = Result<HopResponse, String>> + Send {
        let hop = self.hops.lock().unwrap().remove(0);
        async move { Ok(hop) }
    }
}

fn hop(status: u16, location: Option<&str>, body: &str) -> HopResponse {
    HopResponse {
        status,
        location: location.map(str::to_string),
        content_type: "text/html".to_string(),
        final_url: "http://canned.invalid/".to_string(),
        body: body.as_bytes().to_vec(),
    }
}

#[tokio::test]
async fn redirect_to_forbidden_host_is_rejected() {
    // Hop 1 redirects to the cloud metadata endpoint: the guard must reject
    // the redirect target without ever sending a second request.
    let transport = ScriptedTransport {
        hops: std::sync::Mutex::new(vec![hop(
            302,
            Some("http://169.254.169.254/latest/meta-data/"),
            "",
        )]),
    };
    let err = guarded_fetch_with("http://93.184.216.34/start", &transport, 1_048_576)
        .await
        .unwrap_err();
    assert!(
        err.contains("forbidden"),
        "redirect target must be classified: {err}"
    );
}

#[tokio::test]
async fn redirect_to_allowed_hop_is_followed() {
    // Hop 1 redirects to a public IP literal; hop 2 answers 200. The loop
    // must re-validate the new target and deliver the final response.
    let transport = ScriptedTransport {
        hops: std::sync::Mutex::new(vec![
            hop(302, Some("http://8.8.8.8/landing"), ""),
            hop(200, None, "final body"),
        ]),
    };
    let response = guarded_fetch_with("http://93.184.216.34/start", &transport, 1_048_576)
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"final body");
}

#[tokio::test]
async fn redirect_cap_trips() {
    // Every hop redirects: the cap must stop the loop.
    let transport = ScriptedTransport {
        hops: std::sync::Mutex::new(
            (0..=MAX_GUARDED_REDIRECTS)
                .map(|_| hop(302, Some("http://8.8.8.8/next"), ""))
                .collect(),
        ),
    };
    let err = guarded_fetch_with("http://93.184.216.34/loop", &transport, 1_048_576)
        .await
        .unwrap_err();
    assert!(err.contains("too many redirects"), "got: {err}");
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let transport = ScriptedTransport {
        hops: std::sync::Mutex::new(vec![hop(200, None, "12345")]),
    };
    let err = guarded_fetch_with("http://93.184.216.34/big", &transport, 4)
        .await
        .unwrap_err();
    assert!(err.contains("response too large"), "got: {err}");
}

// ── Streaming byte cap (#408) ──

#[test]
fn push_chunk_errors_when_the_cap_is_crossed_without_appending() {
    let mut buf = Vec::new();
    push_chunk(&mut buf, b"abc", 5).unwrap();
    let err = push_chunk(&mut buf, b"def", 5).unwrap_err();
    assert!(err.contains("response too large"), "got: {err}");
    // The chunk that crossed the cap is not appended.
    assert_eq!(buf, b"abc");
}

#[test]
fn push_chunk_accepts_an_exact_fit() {
    let mut buf = Vec::new();
    push_chunk(&mut buf, b"abcde", 5).unwrap();
    assert_eq!(buf, b"abcde");
    // Zero-byte chunks never overflow a full buffer.
    push_chunk(&mut buf, b"", 5).unwrap();
    assert_eq!(buf, b"abcde");
}

#[test]
fn content_length_over_bails_before_reading_the_body() {
    assert!(content_length_over(Some(2048), 1024));
    // Exactly the cap is fine.
    assert!(!content_length_over(Some(1024), 1024));
    assert!(!content_length_over(Some(0), 1024));
    // Absent header → no early bail; the streaming cap still applies.
    assert!(!content_length_over(None, 1024));
}
