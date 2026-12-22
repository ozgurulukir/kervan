//! Regression tests for compiled-once shared regexes (#1286).

use super::*;

#[test]
fn regexes_are_compiled_once_and_shared_with_wire_scrubber() {
    let guard = ExtractionGuard::new();
    assert!(std::ptr::eq(guard.secret_patterns, credential_regexes()));
    assert!(std::ptr::eq(guard.injection_patterns, injection_regexes()));
    assert!(std::ptr::eq(
        ExtractionGuard::new().secret_patterns,
        credential_regexes()
    ));
    let wire = crate::mesh::wire_scrubber::WireScrubber::new(&[]);
    assert_eq!(
        wire.scrub_text("sk-1234567890abcdef1234567890"),
        "[REDACTED_SECRET]"
    );
    assert_eq!(
        guard.scrub_text("sk-1234567890abcdef1234567890"),
        "[REDACTED_SECRET]"
    );
}
