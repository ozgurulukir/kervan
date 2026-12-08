//! Read-only consistency guard for #601: the four hand-maintained config key
//! systems must agree on the security classification of every key. A drift
//! between them is how a secret or privileged setting becomes silently
//! mutable via `config.set` or a repo-local config.
//!
//! Only rejection paths are exercised here, so these tests have no disk I/O
//! and do not touch the global atomic overrides.

use kervan_core::config::{
    apply_config_mutation, is_allowed_config_key, is_known_config_key, is_privileged_config_key,
    is_secret_config_key, ConfigMutationError, KervanConfig, PROJECT_OVERRIDABLE_KEYS,
};
use kervan_core::config_keys::{
    class_of, descriptor_for, ConfigKeyClass, ConfigValueKind, CONFIG_KEY_DESCRIPTORS, TIER_ENV,
    TIER_PROJECT,
};

#[test]
fn every_project_overridable_key_is_safe() {
    assert!(
        !PROJECT_OVERRIDABLE_KEYS.is_empty(),
        "the allowlist must not silently become empty"
    );
    for key in PROJECT_OVERRIDABLE_KEYS.iter() {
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
        "web.allowed_roots",
        "gateways.web.allowed_roots",
        "trust_gate.enabled",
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

/// The descriptor table is now the authority for classification and tier
/// access. These assertions pin that the legacy helpers agree with it for a
/// representative corpus, so a future edit to either side fails loudly.
#[test]
fn descriptor_table_drives_classification_and_tiers() {
    assert!(!CONFIG_KEY_DESCRIPTORS.is_empty());
    for key in [
        "model",
        "max_turns",
        "teams.default_turn_limit",
        "catalog.fleet_visibility",
    ] {
        let d = descriptor_for(key).unwrap_or_else(|| panic!("missing descriptor for {key}"));
        assert_ne!(
            d.tiers & TIER_PROJECT,
            0,
            "{key} must be project-overridable"
        );
        assert!(PROJECT_OVERRIDABLE_KEYS.contains(&key));
        assert_eq!(class_of(key), ConfigKeyClass::Normal);
        assert!(is_allowed_config_key(key));
    }
    for key in [
        "mcp_allow_project_scope",
        "trust_gate.allow_skill_scripts",
        "trust_gate.trusted_workspaces",
    ] {
        let d = descriptor_for(key).unwrap_or_else(|| panic!("missing descriptor for {key}"));
        assert_eq!(d.tiers & TIER_PROJECT, 0, "{key} must be global-only");
        assert!(!PROJECT_OVERRIDABLE_KEYS.contains(&key));
        assert!(!is_allowed_config_key(key));
    }
    // Descriptors carry a value kind so validation and tests share one table.
    assert_eq!(
        descriptor_for("model").unwrap().value,
        ConfigValueKind::String
    );
    assert_eq!(
        descriptor_for("max_turns").unwrap().value,
        ConfigValueKind::U32
    );
}

#[test]
fn registry_is_well_formed() {
    let mut exact = std::collections::HashSet::new();
    let mut seen_wildcard = false;
    for d in CONFIG_KEY_DESCRIPTORS {
        assert_ne!(d.tiers, 0, "descriptor '{}' has no writable tier", d.path);
        if d.path.ends_with('*') {
            seen_wildcard = true;
            assert!(
                d.tiers & TIER_PROJECT == 0,
                "wildcard '{}' must not carry the project tier: PROJECT_OVERRIDABLE_KEYS \
                 carries exact keys only, so a project-gated wildcard could never be honored",
                d.path
            );
        } else {
            assert!(
                !seen_wildcard,
                "exact entry '{}' follows a wildcard",
                d.path
            );
            assert!(exact.insert(d.path), "duplicate descriptor '{}'", d.path);
        }
    }
    assert!(!PROJECT_OVERRIDABLE_KEYS.is_empty());
}

#[test]
fn secret_classification_precedes_descriptor_rows() {
    assert_eq!(class_of("mesh.identity_secret_key"), ConfigKeyClass::Secret);
    assert_eq!(class_of("Api_Key"), ConfigKeyClass::Secret);
    assert_eq!(
        class_of("teams.tool_permissions"),
        ConfigKeyClass::Privileged
    );
    // Legacy rule was starts_with("wake.webhook_bind"), not exact equality.
    assert_eq!(
        class_of("wake.webhook_bind_suffix"),
        ConfigKeyClass::Privileged
    );
    assert_eq!(class_of("teams.default_turn_limit"), ConfigKeyClass::Normal);
    assert!(descriptor_for("not_a_real_key").is_none());
    assert!(!is_allowed_config_key("not_a_real_key"));
}

#[test]
fn known_global_only_keys_report_their_tier_instead_of_unknown() {
    let mut cfg = KervanConfig::default();
    for key in [
        "mcp_allow_project_scope",
        "trust_gate.allow_skill_scripts",
        "trust_gate.trusted_workspaces",
    ] {
        assert!(is_known_config_key(key), "registry must know {key}");
        assert_eq!(
            apply_config_mutation(&mut cfg, key, serde_json::json!(true), true),
            Err(ConfigMutationError::NotSettable {
                key: key.to_string(),
                tier: "global config file".to_string(),
            }),
            "{key} must report its owning tier, not UnknownKey"
        );
    }
}

/// Wholesale replacement of the bare `network` / `mesh` section blocks was
/// never settable through `config.set`; the registry must not widen that
/// surface (they stay privileged-classified, so the classification itself is
/// unchanged from the legacy helper).
#[test]
fn bare_section_heads_stay_global_file_only() {
    for key in ["network", "mesh"] {
        assert!(is_privileged_config_key(key), "{key} stays privileged");
        assert!(
            !is_allowed_config_key(key),
            "{key} must not be set-writable"
        );
        let mut cfg = KervanConfig::default();
        assert_eq!(
            apply_config_mutation(&mut cfg, key, serde_json::json!({}), true),
            Err(ConfigMutationError::NotSettable {
                key: key.to_string(),
                tier: "global config file".to_string(),
            }),
            "{key} must be rejected as global-file-only, not newly settable"
        );
    }
}

/// The legacy "token" substring quirk is deliberate (#601): `max_tokens` is
/// runtime-secret, so `config.set` rejects it even though a descriptor row
/// exists. Pin both the row class and the mutation result so neither side
/// drifts silently.
#[test]
fn max_tokens_stays_secret_via_token_substring() {
    assert!(is_secret_config_key("max_tokens"));
    let d = descriptor_for("max_tokens").expect("descriptor row for max_tokens");
    assert_eq!(d.class, ConfigKeyClass::Secret);
    let mut cfg = KervanConfig::default();
    assert_eq!(
        apply_config_mutation(&mut cfg, "max_tokens", serde_json::json!(4096), true),
        Err(ConfigMutationError::SecretNotAllowed)
    );
}

/// The table's env tier must track `apply_env_override` in `config.rs`, which
/// reads exactly `KERVAN_PROFILE`, `KERVAN_MODEL`/`ANTHROPIC_MODEL`,
/// `KERVAN_API_TYPE`, `KERVAN_MAX_TURNS` and `KERVAN_MAX_BUDGET_USD`.
#[test]
fn env_tier_rows_match_apply_env_override() {
    let mut from_table: Vec<&str> = CONFIG_KEY_DESCRIPTORS
        .iter()
        .filter(|d| !d.path.ends_with('*') && d.tiers & TIER_ENV != 0)
        .map(|d| d.path)
        .collect();
    from_table.sort_unstable();
    let mut env_written = [
        "api_type",
        "max_budget_usd",
        "max_turns",
        "model",
        "primary_profile",
    ];
    env_written.sort_unstable();
    assert_eq!(from_table, env_written);
}
