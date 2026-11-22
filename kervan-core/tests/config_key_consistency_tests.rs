//! Read-only consistency guard for #601: the four hand-maintained config key
//! systems must agree on the security classification of every key. A drift
//! between them is how a secret or privileged setting becomes silently
//! mutable via `config.set` or a repo-local config.
//!
//! Only rejection paths are exercised here, so these tests have no disk I/O
//! and do not touch the global atomic overrides.

use kervan_core::config::{
    apply_config_mutation, is_allowed_config_key, is_privileged_config_key, is_secret_config_key,
    ConfigMutationError, KervanConfig, PROJECT_OVERRIDABLE_KEYS,
};

#[test]
fn every_project_overridable_key_is_safe() {
    assert!(
        !PROJECT_OVERRIDABLE_KEYS.is_empty(),
        "the allowlist must not silently become empty"
    );
    for key in PROJECT_OVERRIDABLE_KEYS {
        assert!(
            !is_secret_config_key(key),
            "project config must never carry a secret key: {key}"
        );
        assert!(
            !is_privileged_config_key(key),
            "project config must never carry a privileged key: {key}"
        );
        assert!(
            is_allowed_config_key(key),
            "project key '{key}' must also be a recognized mutation key"
        );
    }
}

#[test]
fn secret_keys_are_rejected_even_with_confirm() {
    for key in [
        "api_key",
        "telegram.token",
        "mesh.identity_secret_key",
        "some_password",
        "auth_secret",
        // Classification is case-insensitive; keep a mixed-case sample so a
        // future "optimization" to exact matching fails here.
        "Api_Key",
        "Telegram.Token",
    ] {
        assert!(
            is_secret_config_key(key),
            "expected secret classification: {key}"
        );
        let mut cfg = KervanConfig::default();
        assert_eq!(
            apply_config_mutation(&mut cfg, key, serde_json::json!("x"), true),
            Err(ConfigMutationError::SecretNotAllowed),
            "secret key '{key}' must be rejected regardless of confirm"
        );
    }
}

#[test]
fn privileged_keys_require_confirmation() {
    for key in [
        "permissions",
        "network.allow_private",
        "mesh.trust_tiers",
        "bash_env_allowlist",
        "wake.webhook_bind",
        "Permissions",
        "Network.Allow_Private",
    ] {
        assert!(
            is_privileged_config_key(key),
            "expected privileged classification: {key}"
        );
        let mut cfg = KervanConfig::default();
        assert_eq!(
            apply_config_mutation(&mut cfg, key, serde_json::json!("x"), false),
            Err(ConfigMutationError::ConfirmationRequired(key.to_string())),
            "privileged key '{key}' must require confirm: true"
        );
    }
}

#[test]
fn unknown_keys_are_rejected() {
    let mut cfg = KervanConfig::default();
    let key = "definitely_not_a_config_key";
    assert!(!is_allowed_config_key(key));
    assert_eq!(
        apply_config_mutation(&mut cfg, key, serde_json::json!(1), true),
        Err(ConfigMutationError::UnknownKey(key.to_string()))
    );
}
