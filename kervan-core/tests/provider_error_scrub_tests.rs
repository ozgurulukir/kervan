//! Regression pins for #1195/#1220: provider error bodies are scrubbed with
//! the daemon's configured scrubber before they can reach `ApiError` (and
//! therefore IPC events/gateways).

const ANTHROPIC: &str = include_str!("../src/api/anthropic_client.rs");
const OPENAI: &str = include_str!("../src/api/openai_client.rs");
const SCRUB: &str = include_str!("../src/api/error_scrub.rs");
const CONFIG_BUILD: &str = include_str!("../src/startup/config_build.rs");

#[test]
fn provider_error_bodies_are_scrubbed_before_api_error_construction() {
    // #1220: the shared helper scrubs through the caller's configured
    // scrubber — a default scrubber knows no exact secrets and would let a
    // configured non-pattern secret through into ApiError.
    assert!(
        SCRUB.contains("scrubber.scrub_text(raw)"),
        "shared helper must scrub the body with the caller's scrubber"
    );
    assert!(
        !SCRUB.contains("WireScrubber::default().scrub_text"),
        "shared helper must not fall back to a secret-less default scrubber"
    );
    for (name, src) in [("anthropic", ANTHROPIC), ("openai", OPENAI)] {
        assert!(
            src.contains("scrub_error_body(&self.scrubber, &raw)"),
            "{name}: error body must be scrubbed with the configured scrubber"
        );
        assert!(
            src.contains("RETRY_AFTER"),
            "{name}: Retry-After must be observed, not discarded"
        );
    }
}

#[test]
fn daemon_installs_configured_secrets_on_both_adapters() {
    // The runtime regression test exercises the adapters directly; this pin
    // guards the startup wire that supplies them the daemon's secret list.
    assert!(
        CONFIG_BUILD.contains("kervan_config.wire_secret_values_with_api_key("),
        "daemon must include config secrets plus the resolved API key"
    );
    assert_eq!(
        CONFIG_BUILD.matches(".with_scrubber(").count(),
        2,
        "both OpenAI and Anthropic clients must receive the configured scrubber"
    );
}

#[test]
fn non_pdf_documents_are_visibly_rejected() {
    const SRC: &str = include_str!("../src/api/openai_client/turn_builder/user.rs");
    assert!(!SRC.contains("[Attached document:"));
    assert!(SRC.contains("[Unsupported attached document:"));
}
