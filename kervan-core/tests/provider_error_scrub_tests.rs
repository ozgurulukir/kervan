//! Regression pins for #1195: provider error bodies are scrubbed before
//! they can reach `ApiError` (and therefore IPC events/gateways).

const ANTHROPIC: &str = include_str!("../src/api/anthropic_client.rs");
const OPENAI: &str = include_str!("../src/api/openai_client.rs");

#[test]
fn provider_error_bodies_are_scrubbed_before_api_error_construction() {
    for (name, src) in [("anthropic", ANTHROPIC), ("openai", OPENAI)] {
        assert!(
            src.contains("WireScrubber::default().scrub_text(&raw)"),
            "{name}: error body must be scrubbed before the match"
        );
        assert!(
            src.contains("RETRY_AFTER"),
            "{name}: Retry-After must be observed, not discarded"
        );
    }
}

#[test]
fn non_pdf_documents_are_visibly_rejected() {
    const SRC: &str = include_str!("../src/api/openai_client/turn_builder/user.rs");
    assert!(!SRC.contains("[Attached document:"));
    assert!(SRC.contains("[Unsupported attached document:"));
}
