//! Startup banner ported from `gateways/web/src/startupBanner.ts`.
//!
//! The token parameter exists so the same test can prove a secret never
//! reaches a log line; the value is deliberately never rendered.

use std::path::Path;

const NON_LOOPBACK_WARNING: &str = "   WARNING: plaintext HTTP on a non-loopback bind — \
     the token and session cookie travel unencrypted; terminate TLS in front of this gateway.";

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Renders the banner lines. A wildcard bind is shown as `localhost` because
/// that is the address an operator can actually browse to.
pub fn startup_log_lines(host: &str, port: u16, token: &str, cwd: &Path) -> Vec<String> {
    let _ = token;
    let display = if host == "0.0.0.0" { "localhost" } else { host };
    let mut lines = vec![
        format!("\nKervan Web running at http://{display}:{port}/?token=[REDACTED]"),
        format!("   Address: {display}:{port}"),
        "   Auth: set KERVAN_WEB_TOKEN or web.token in config, then append the token to the URL above"
            .to_owned(),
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
