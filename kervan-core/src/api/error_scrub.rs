//! Shared provider error-body hygiene (#1195).
//!
//! Both provider adapters need the same two steps on a non-success HTTP
//! response: scrub the body before it becomes an `ApiError` (and reaches IPC
//! and gateway rendering), and log `Retry-After` without letting a hostile
//! endpoint inject arbitrary text into lifecycle logs. Keeping them here
//! avoids duplicating the block in each client.

use crate::mesh::wire_scrubber::WireScrubber;

/// Scrub a provider error body before it enters `ApiError`.
pub(crate) fn scrub_error_body(raw: &str) -> String {
    let scrubbed = WireScrubber::default().scrub_text(raw);
    if scrubbed != raw {
        crate::log_lifecycle!(warn, "provider error body was scrubbed before IPC");
    }
    scrubbed
}

/// Log a provider-supplied `Retry-After` value safely: scrub it and cap the
/// length so an endpoint cannot inject a long forged log line (#1195 review).
pub(crate) fn log_retry_after(value: Option<&str>) {
    if let Some(value) = value {
        let scrubbed = WireScrubber::default().scrub_text(value);
        let capped: String = scrubbed.chars().take(64).collect();
        crate::log_lifecycle!(info, "provider rate limit Retry-After: {}", capped);
    }
}
