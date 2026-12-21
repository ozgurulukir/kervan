//! Security response headers for the web gateway's static file server.
//!
//! Ported from `gateways/web/src/securityHeaders.ts`. The entry URL carries the
//! session token, so `Referrer-Policy: no-referrer` stops subresources leaking
//! it in `Referer`. The CSP is strictly self-scoped: every script and style is
//! vendored under `public/vendor/`, so a policy binding cannot be weakened by
//! an injected tag pointing at a public CDN. `frame-ancestors 'none'` blocks
//! clickjacking of the operator session; `img-src *` stays permissive because
//! transcripts render model-produced remote images.

const CSP: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self'; ",
    "style-src 'self' 'unsafe-inline'; ",
    "img-src * data: blob:; ",
    "media-src 'self' data: blob:; ",
    "worker-src 'self' blob:; ",
    "font-src 'self' data:; ",
    "connect-src 'self'; ",
    "base-uri 'self'; ",
    "form-action 'self'; ",
    "frame-ancestors 'none'"
);

/// The three headers every gateway response carries. A caller adding its own
/// headers must append this set last so it cannot relax the CSP.
pub const SECURITY_HEADERS: [(&str, &str); 3] = [
    ("Content-Security-Policy", CSP),
    ("Referrer-Policy", "no-referrer"),
    ("X-Content-Type-Options", "nosniff"),
];

#[cfg(test)]
#[path = "security_headers_tests.rs"]
mod tests;
