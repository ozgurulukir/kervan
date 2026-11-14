//! Outbound HTTP host validation (SSRF guard).
//!
//! Outbound fetches of model- or peer-supplied URLs must never reach
//! loopback, private, link-local, or other non-public address space: a
//! prompt-injected page can otherwise direct the daemon to probe localhost
//! services, the LAN, or cloud instance metadata endpoints
//! (`169.254.169.254`) — and the fetch tool runs read-only, so headless
//! engines (sub-agents, cron, teams) execute it without operator approval.
//!
//! Every fetch target is validated before the first request and re-validated
//! on every redirect hop: the scheme must be http/https, the URL must not
//! carry embedded credentials, the host must not be an IP literal in a
//! forbidden range, and for DNS names every resolved address is classified.
//! The connection is then pinned to the validated address set
//! (`ClientBuilder::resolve_to_addrs`), so a DNS-rebinding switch between
//! validation and connect cannot route the request into protected ranges.
//!
//! Escaping the guard (fetching a localhost service from a local service
//! integration, for example) is a deliberate operator decision and has no
//! knob yet; the failure mode is fail-closed.

use reqwest::Url;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Redirect hop cap for guarded fetches; mirrors the fetch tool's own limit.
pub const MAX_GUARDED_REDIRECTS: usize = 5;

/// True when the address may never be an outbound fetch destination.
///
/// Covers loopback, unspecified, RFC 1918 private, CGNAT (100.64/10),
/// link-local (including the `169.254.169.254` metadata endpoint), IPv4
/// multicast/reserved/benchmarking, IPv4-mapped and IPv4-compatible IPv6,
/// IPv6 unique-local, site-local, link-local, multicast, and documentation
/// ranges.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 127 // loopback
                || o == [0, 0, 0, 0] // unspecified
                || o[0] == 10 // RFC 1918 10/8
                || (o[0] == 172 && (o[1] & 0xf0) == 16) // RFC 1918 172.16/12
                || (o[0] == 192 && o[1] == 168) // RFC 1918 192.168/16
                || (o[0] == 169 && o[1] == 254) // link-local + cloud metadata
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT 100.64/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
                || (o[0] == 192 && o[1] == 0 && o[2] == 2) // 192.0.2.0/24 documentation
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking 198.18/15
                || (o[0] == 198 && o[1] == 51 && o[2] == 100) // documentation 198.51.100/24
                || (o[0] == 203 && o[1] == 0 && o[2] == 113) // documentation 203.0.113/24
                || o[0] >= 224 // multicast 224/4 + reserved 240/4 + broadcast
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            // IPv4-mapped (::ffff:a.b.c.d, s[5]==0xffff) → classify the
            // inner IPv4. IPv4-compatible (::a.b.c.d, whole ::/96 prefix
            // zero) is deprecated — forbidden outright.
            if s[0..5].iter().all(|&seg| seg == 0) {
                if s[5] == 0xffff {
                    return is_forbidden_ip(IpAddr::V4(std::net::Ipv4Addr::new(
                        (s[6] >> 8) as u8,
                        (s[6] & 0xff) as u8,
                        (s[7] >> 8) as u8,
                        (s[7] & 0xff) as u8,
                    )));
                }
                if s[5] == 0 {
                    return true;
                }
            }
            s == [0, 0, 0, 0, 0, 0, 0, 1] // loopback ::1
                || s == [0, 0, 0, 0, 0, 0, 0, 0] // unspecified ::
                || (s[0] & 0xfe00) == 0xfc00 // unique-local fc00::/7
                || (s[0] & 0xffc0) == 0xfec0 // site-local fec0::/10 (deprecated)
                || (s[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || s[0] >= 0xff00 // multicast ff00::/8
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation 2001:db8::/32
        }
    }
}

/// A validated outbound fetch target: parsed URL plus the address set the
/// connection must be pinned to.
#[derive(Debug, Clone)]
pub struct GuardedTarget {
    pub url: Url,
    pub addrs: Vec<SocketAddr>,
}

fn validate_url_parts(url: &Url) -> Result<(), String> {
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("only http:// and https:// URLs are fetchable".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URLs with embedded credentials are not fetchable".to_string());
    }
    if url.host_str().is_none() {
        return Err("URL has no host".to_string());
    }
    Ok(())
}

/// Resolve and validate an outbound http(s) URL. Returns the parsed URL and
/// the validated socket addresses to pin the connection to.
pub async fn resolve_target(raw: &str) -> Result<GuardedTarget, String> {
    let url = Url::parse(raw).map_err(|e| format!("invalid URL: {}", e))?;
    validate_url_parts(&url)?;
    let host = url.host_str().ok_or("URL has no host")?.to_string();
    let port = url
        .port_or_known_default()
        .ok_or("URL has no resolvable port")?;
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|e| format!("DNS resolution failed for {}: {}", host, e))?
            .collect(),
    };
    if addrs.is_empty() {
        return Err(format!("host {} resolved to no addresses", host));
    }
    for a in &addrs {
        if is_forbidden_ip(a.ip()) {
            return Err(format!(
                "host {} resolves to a forbidden address ({}) — loopback, private, link-local and reserved ranges are not fetchable",
                host,
                a.ip()
            ));
        }
    }
    Ok(GuardedTarget { url, addrs })
}

/// Build a request client pinned to the target's validated addresses, with
/// redirects disabled — callers follow redirects hop-by-hop through
/// [`resolve_target`] so every hop re-validates.
pub fn guarded_client(
    target: &GuardedTarget,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent("Kervan/1.0")
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    for a in &target.addrs {
        builder = builder.resolve(target.url.host_str().unwrap_or_default(), *a);
    }
    builder
        .build()
        .map_err(|e| format!("failed to build guarded HTTP client: {}", e))
}

/// Validate and fetch a URL to text, re-validating each redirect hop.
/// Convenience wrapper for callers that just need the body (template
/// import); the body is capped at `max_bytes` (larger → error).
pub async fn guarded_get_text(
    raw_url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(u16, String), (u16, String)> {
    let mut current = resolve_target(raw_url).await.map_err(|e| (0, e))?;
    let mut redirects = 0usize;
    let response = loop {
        let client = guarded_client(&current, timeout).map_err(|e| (0, e))?;
        let resp = client
            .get(current.url.clone())
            .send()
            .await
            .map_err(|e| (0, format!("HTTP request failed: {}", e)))?;
        if resp.status().is_redirection() {
            redirects += 1;
            if redirects > MAX_GUARDED_REDIRECTS {
                return Err((0, "too many redirects".to_string()));
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| (0, "redirect without Location header".to_string()))?;
            let next = current
                .url
                .join(loc)
                .map_err(|e| (0, format!("invalid redirect target: {}", e)))?;
            current = resolve_target(next.as_str()).await.map_err(|e| (0, e))?;
            continue;
        }
        break resp;
    };
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| (0, format!("failed to read body: {}", e)))?;
    if bytes.len() > max_bytes {
        return Err((
            0,
            format!(
                "response too large: {} bytes (max {})",
                bytes.len(),
                max_bytes
            ),
        ));
    }
    let body = String::from_utf8_lossy(&bytes).to_string();
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn forbidden_ipv4_ranges() {
        for ip in [
            "127.0.0.1",
            "127.8.8.8",
            "0.0.0.0",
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
    async fn rejects_localhost_dns() {
        // `localhost` resolves to loopback on any sane host — hermetic.
        assert!(resolve_target("http://localhost:8080/x").await.is_err());
    }

    #[tokio::test]
    async fn accepts_public_ip_literal() {
        // Validation only — no request is sent.
        assert!(resolve_target("http://8.8.8.8/dns-query").await.is_ok());
    }
}
