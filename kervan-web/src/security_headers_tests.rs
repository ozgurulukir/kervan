//! Security header policy tests (#1230), ported from `securityHeaders.test.ts`.

use super::*;
use std::collections::HashMap;

#[test]
fn headers_bind_scripts_to_self_and_block_framing() {
    let headers: HashMap<_, _> = SECURITY_HEADERS.iter().copied().collect();
    let csp = headers["Content-Security-Policy"];
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(headers["Referrer-Policy"], "no-referrer");
    assert_eq!(headers["X-Content-Type-Options"], "nosniff");
}
