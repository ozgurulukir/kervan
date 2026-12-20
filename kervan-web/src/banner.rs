//! Startup banner ported from `gateways/web/src/startupBanner.ts`.
//!
//! The token parameter exists so the same test can prove a secret never
//! reaches a log line; the value is deliberately never rendered.

use std::path::Path;

const NON_LOOPBACK_WARNING: &str = "   WARNING: plaintext HTTP on a non-loopback bind — \
     requests and any future credentials travel unencrypted; terminate TLS in front of this gateway.";

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// IPv6 literals need brackets in a URL authority (#1254 review).
fn authority(host: &str) -> String {
    if host.starts_with('[') || !host.contains(':') {
        host.to_owned()
    } else {
        format!("[{host}]")
    }
}

/// Renders the banner lines. A wildcard bind is shown as `localhost` because
/// that is the address an operator can actually browse to. Token auth is not
/// wired in this skeleton, so the URL advertises no credential: telling the
/// operator to append one would be a false gateway-surface claim.
pub fn startup_log_lines(host: &str, port: u16, token: &str, cwd: &Path) -> Vec<String> {
    let _ = token;
    let display = if host == "0.0.0.0" { "localhost" } else { host };
    let authority = authority(display);
    let mut lines = vec![
        format!("\nKervan Web running at http://{authority}:{port}/"),
        format!("   Address: {authority}:{port}"),
        "   Auth: not wired in this Rust skeleton — keep the bind on loopback".to_owned(),
        format!("   Host: {host} (localhost-only default; --host 0.0.0.0 enables UNENCRYPTED LAN access)"),
    ];
    if !is_loopback(host) {
        lines.push(NON_LOOPBACK_WARNING.to_owned());
    }
    lines.push(format!("   CWD: {}", cwd.display()));
    lines
}

#[cfg(test)]
#[path = "banner_tests.rs"]
mod tests;
