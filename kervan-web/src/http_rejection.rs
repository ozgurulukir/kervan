//! HTTP-side refusals, ported from `gateways/web/src/httpRejection.ts`.
//!
//! `/api/auth` 401/429s, entry-document 401/429s and static 404s all go
//! through one keyed, throttled rejection log, so a guess storm collapses into
//! one journal line per key (#1200). An auth-throttle lockout answers 429 with
//! a `Retry-After` header derived from the injected clock.

use crate::auth_session::AuthDecision;
use crate::rejection_log::{loggable, RejectionLog};
use crate::security_headers::SECURITY_HEADERS;

pub struct RefusalResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: &'static str,
}

/// One keyed refusal: repeated guesses collapse into one journal line. The
/// returned response carries security headers and, when throttled, a rounded-up
/// `Retry-After` in seconds.
pub fn create_http_refusal(
    log: &RejectionLog,
    decision: &AuthDecision,
    surface: &str,
    key: &str,
    remote: Option<&str>,
) -> RefusalResponse {
    let throttled = decision.status == Some(429);
    let suffix = if throttled { " (throttled)" } else { "" };
    log.log(
        key,
        &format!(
            "[web-auth] {} refusal on {} from {}{}",
            decision.status.unwrap_or(401),
            loggable(surface, 80),
            loggable(remote.unwrap_or("unknown"), 80),
            suffix
        ),
    );
    let mut headers: Vec<(String, String)> = SECURITY_HEADERS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    if throttled {
        let retry_after = decision.retry_after_ms.unwrap_or(0).div_ceil(1000);
        headers.push(("Retry-After".to_owned(), retry_after.to_string()));
    }
    RefusalResponse {
        status: decision.status.unwrap_or(401),
        headers,
        body: if throttled {
            "Too Many Requests: token attempts throttled. Retry later.\n"
        } else {
            "Unauthorized: Missing or invalid authentication token.\n"
        },
    }
}

#[cfg(test)]
#[path = "http_rejection_tests.rs"]
mod tests;
