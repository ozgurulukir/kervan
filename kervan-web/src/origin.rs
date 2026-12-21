//! Host and Origin validation, ported from `gateways/web/src/origin.ts`.
//!
//! Defense-in-depth behind the bearer token: on a loopback bind the `Host`
//! header must name a loopback host, which rejects the DNS-rebinding shape
//! (a rebound page sends its attacker domain as `Host`). The `Origin` check
//! stops a cross-site page from opening a socket even with a token, while
//! non-browser clients that send no `Origin` are left alone.

/// Split a `Host`-style value (`hostname[:port]`, IPv6 in brackets).
fn split_host(host: &str) -> (&str, &str) {
    if let Some(rest) = host.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let port = rest[end + 1..].strip_prefix(':').unwrap_or("");
            return (&rest[..end], port);
        }
    }
    match host.rfind(':') {
        Some(idx) => (&host[..idx], &host[idx + 1..]),
        None => (host, ""),
    }
}

/// `localhost`, `::1` and any dotted `127.x.x.x` (1-3 digits per octet).
pub fn is_loopback_hostname(hostname: &str) -> bool {
    let h = hostname.to_ascii_lowercase();
    if h == "localhost" || h == "::1" {
        return true;
    }
    let Some(rest) = h.strip_prefix("127.") else {
        return false;
    };
    let mut parts = rest.split('.');
    parts.all(|part| {
        !part.is_empty() && part.len() <= 3 && part.bytes().all(|byte| byte.is_ascii_digit())
    }) && rest.matches('.').count() == 2
}

/// Non-loopback binds (LAN deployments) accept any Host: it cannot be pinned
/// to a value the operator did not configure, and access stays token-gated.
pub fn is_host_header_allowed(request_host: Option<&str>, bound_host: Option<&str>) -> bool {
    let Some(bound) = bound_host else {
        return true;
    };
    if !is_loopback_hostname(bound) {
        return true;
    }
    let Some(request) = request_host else {
        return false;
    };
    is_loopback_hostname(split_host(request).0)
}

/// Parse the authority of an `http(s)://host[:port]` Origin. Returns its
/// hostname (brackets stripped) and port, or `None` for any other scheme or
/// malformed input. An explicit scheme-default port is normalized away, as
/// `new URL()` does in the Node gateway.
fn origin_parts(origin: &str) -> Option<(&str, &str)> {
    let (is_tls, rest) = match origin.strip_prefix("http://") {
        Some(rest) => (false, rest),
        None => (true, origin.strip_prefix("https://")?),
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    let (host, port) = split_host(authority);
    let port = if (is_tls && port == "443") || (!is_tls && port == "80") {
        ""
    } else {
        port
    };
    Some((host, port))
}

/// Allowed when no Origin is present, or its scheme is http(s), its port
/// matches the request Host, and its host equals the Host or both are loopback
/// names. Compares ports as-written: browsers omit the default port on both.
pub fn is_origin_allowed(origin: Option<&str>, request_host: Option<&str>) -> bool {
    let Some(origin) = origin.filter(|value| !value.is_empty()) else {
        return true;
    };
    let Some(request_host) = request_host else {
        return false;
    };
    let Some((origin_host, origin_port)) = origin_parts(origin) else {
        return false;
    };
    let (request_hostname, request_port) = split_host(request_host);
    if origin_port != request_port {
        return false;
    }
    let origin_host = origin_host.to_ascii_lowercase();
    let request_hostname = request_hostname.to_ascii_lowercase();
    origin_host == request_hostname
        || (is_loopback_hostname(&origin_host) && is_loopback_hostname(&request_hostname))
}

#[cfg(test)]
#[path = "origin_tests.rs"]
mod tests;
