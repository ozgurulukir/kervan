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
//! Transition prefixes that wrap an IPv4 address (6to4, NAT64) are unwrapped
//! and the inner address classified, and response bodies are streamed under
//! the byte cap with content-encoding disabled (see [`transport`]).
//!
//! The redirect-follow loop lives here as [`guarded_fetch`]: a single shared
//! loop for both outbound consumers (the `WebFetchTool` body fetch and
//! template URL import), so a guard change can never be applied to one loop
//! but not the other. The per-hop transport is injected ([`HopTransport`]),
//! which makes the redirect re-validation logic testable hermetically — the
//! real transport would otherwise be unconnectable from tests, because the
//! guard correctly forbids loopback mock servers.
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
/// Covers "this network" 0/8, loopback, RFC 1918 private, CGNAT (100.64/10),
/// link-local (including the `169.254.169.254` metadata endpoint), IPv4
/// multicast/reserved/benchmarking, IPv4-mapped and IPv4-compatible IPv6,
/// transition prefixes wrapping an IPv4 address (6to4 `2002::/16`, NAT64
/// `64:ff9b::/96` and the RFC 8215 local-use `64:ff9b:1::/48` — unwrapped and
/// the inner address classified; Teredo `2001:0::/32` rejected outright),
/// IPv6 unique-local, site-local, link-local, multicast, and documentation
/// ranges.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 0 // "this network" 0/8 — never a legitimate fetch target
                || o[0] == 127 // loopback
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
                    return is_forbidden_ip(IpAddr::V4(inner_v4(s[6], s[7])));
                }
                if s[5] == 0 {
                    return true;
                }
            }
            // Transition prefixes that wrap an IPv4 address — unwrap and
            // classify the inner one, so 6to4 cannot smuggle loopback and
            // NAT64 cannot smuggle the metadata endpoint past the guard.
            // Teredo (2001:0::/32) tunnels arbitrary IPv4 → rejected
            // outright.
            if s[0] == 0x2002 {
                return is_forbidden_ip(IpAddr::V4(inner_v4(s[1], s[2]))); // 6to4 2002::/16
            }
            if s[0] == 0x64 && s[1] == 0xff9b {
                let well_known_96 = s[2..6].iter().all(|&seg| seg == 0); // 64:ff9b::/96
                let local_use_48 = s[2] == 1 && s[3..6].iter().all(|&seg| seg == 0); // RFC 8215 64:ff9b:1::/48
                if well_known_96 || local_use_48 {
                    return is_forbidden_ip(IpAddr::V4(inner_v4(s[6], s[7])));
                }
            }
            if s[0] == 0x2001 && s[1] == 0 {
                return true; // Teredo 2001:0::/32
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

/// Reconstruct the IPv4 address wrapped by a transition prefix from two u16
/// segments.
fn inner_v4(high: u16, low: u16) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::new(
        (high >> 8) as u8,
        (high & 0xff) as u8,
        (low >> 8) as u8,
        (low & 0xff) as u8,
    )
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
    let host_raw = url.host_str().ok_or("URL has no host")?;
    // The `url` crate serializes IPv6 hosts bracketed ("[::1]"), which fails
    // IpAddr parsing and DNS lookup alike; strip the brackets so literal
    // hosts are actually classified by the guard instead of being rejected
    // as unresolvable (the classification path must never be skipped).
    let host = host_raw.trim_start_matches('[').trim_end_matches(']');
    let port = url
        .port_or_known_default()
        .ok_or("URL has no resolvable port")?;
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host, port))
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
/// [`resolve_target`] so every hop re-validates. Auto-decompression is
/// disabled on the client: the byte cap counts the bytes actually buffered,
/// and decompression must never happen ahead of it — a few hundred KiB of
/// compressed input can expand ~1000x and blow the cap after the fact.
pub fn guarded_client(
    target: &GuardedTarget,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent("Kervan/1.0")
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_deflate();
    if !target.addrs.is_empty() {
        builder =
            builder.resolve_to_addrs(target.url.host_str().unwrap_or_default(), &target.addrs);
    }
    builder
        .build()
        .map_err(|e| format!("failed to build guarded HTTP client: {}", e))
}

/// One validated hop's reply and the transports delivering it — the
/// production reqwest transport streams the body under the byte cap.
mod transport;
pub use transport::{HopResponse, HopTransport, HttpTransport};

/// Validate and fetch a URL, re-validating each redirect hop through the
/// given transport. Body is capped at `max_bytes` (larger → error).
pub async fn guarded_fetch_with<T: HopTransport + Sync>(
    raw_url: &str,
    transport: &T,
    max_bytes: usize,
) -> Result<HopResponse, String> {
    let mut current = resolve_target(raw_url).await?;
    let mut redirects = 0usize;
    loop {
        let response = transport.fetch(&current).await?;
        if (300..400).contains(&response.status) {
            redirects += 1;
            if redirects > MAX_GUARDED_REDIRECTS {
                return Err("too many redirects".to_string());
            }
            let loc = response
                .location
                .ok_or("redirect without Location header".to_string())?;
            let next = current
                .url
                .join(&loc)
                .map_err(|e| format!("invalid redirect target: {}", e))?;
            current = resolve_target(next.as_str()).await?;
            continue;
        }
        if response.body.len() > max_bytes {
            return Err(format!(
                "response too large: {} bytes (max {})",
                response.body.len(),
                max_bytes
            ));
        }
        return Ok(response);
    }
}

/// Validate and fetch a URL over the real HTTP transport, re-validating
/// each redirect hop.
pub async fn guarded_fetch(
    raw_url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<HopResponse, String> {
    guarded_fetch_with(raw_url, &HttpTransport { timeout, max_bytes }, max_bytes).await
}

#[cfg(test)]
mod tests;
