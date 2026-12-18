//! startup_warning_tests (split from startup.rs).
//! Stays beside the startup-private helpers it exercises; the
//! trust-gate suite itself lives in trust_gate.rs.

use super::*;

#[test]
fn missing_key_warning_names_init_config_and_env() {
    // No clause echoes the hint: its name is credential-shaped, so printing
    // it is cleartext logging (CodeQL rust/cleartext-logging).
    let anthropic = missing_api_key_warning("glm52", "anthropic");
    for needle in "kervan init|model_profiles.glm52.api_key|ANTHROPIC_API_KEY".split('|') {
        assert!(anthropic.contains(needle), "hint must name {needle}");
    }
    let openai = missing_api_key_warning("primary", "openai");
    assert!(openai.contains("OPENAI_API_KEY"), "openai pins the env var");
    assert!(
        !openai.contains("ANTHROPIC_API_KEY"),
        "must not name the anthropic var"
    );
}
