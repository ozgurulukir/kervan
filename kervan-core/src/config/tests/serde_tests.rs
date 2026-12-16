use super::super::*;
use super::{config_in, ENV_TEST_LOCK};
use tempfile::TempDir;

#[test]
fn test_default_values() {
    let config = KervanConfig::default();
    assert_eq!(config.model, "claude-sonnet-4-20250514");
    assert!(config.fallback_models.is_empty());
    assert_eq!(config.max_retries_per_model, 2);
    assert_eq!(config.teams, TeamsConfig::default());
    assert!(config.teams.enabled);
    assert_eq!(config.teams.max_subagents_per_team, 8);
    // Agentic-safe defaults: the turn limit must not bind before the
    // per-agent cost cap or wall-clock timeout; the team-total budget
    // must cover a fully-staffed team at the per-agent cap.
    assert_eq!(config.teams.default_turn_limit, 50);
    assert_eq!(config.teams.max_total_budget_usd, 50.0);
    assert_eq!(config.teams.max_cost_per_agent, Some(5.0));
    assert_eq!(config.teams.agent_timeout_secs, 900);
    assert_eq!(config.teams.max_tokens_per_agent, None);
    assert!(config.teams.lean_subagent_context);
    assert_eq!(config.bash_max_timeout_ms, 600_000);
    assert!(config.extra.is_empty());
}

#[test]
fn test_teams_config_custom_json() {
    let json_data = r#"{
            "teams": {
                "enabled": false,
                "max_subagents_per_team": 16,
                "max_total_budget_usd": 5.0,
                "default_turn_limit": 20,
                "step_by_step_default": true
            }
        }"#;
    let config: KervanConfig = serde_json::from_str(json_data).unwrap();
    assert!(!config.teams.enabled);
    assert_eq!(config.teams.max_subagents_per_team, 16);
    assert_eq!(config.teams.max_total_budget_usd, 5.0);
    assert_eq!(config.teams.default_turn_limit, 20);
    assert!(config.teams.step_by_step_default);
}

#[test]
fn test_teams_lean_subagent_context_knob() {
    // Missing knob = lean sub-agent context ON (the point of #141).
    let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
    assert!(config.teams.lean_subagent_context);
    // Opt-out restores exact full prompt inheritance for sub-agents.
    let config: KervanConfig =
        serde_json::from_str(r#"{"teams": {"lean_subagent_context": false}}"#).unwrap();
    assert!(!config.teams.lean_subagent_context);
}

#[test]
fn test_teams_tool_permissions_knob() {
    // Missing knob = the safe read-only default.
    let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
    assert_eq!(config.teams.tool_permissions, TeamToolPermissions::ReadOnly);

    for (raw, expected) in [
        ("inherit", TeamToolPermissions::Inherit),
        ("bypass", TeamToolPermissions::Bypass),
        ("read_only", TeamToolPermissions::ReadOnly),
    ] {
        let json = format!(r#"{{"teams": {{"tool_permissions": "{raw}"}}}}"#);
        let config: KervanConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.teams.tool_permissions, expected);
    }

    // Unknown values must fail loudly, not fall back to read-only.
    let bad: Result<KervanConfig, _> =
        serde_json::from_str(r#"{"teams": {"tool_permissions": "yolo"}}"#);
    assert!(bad.is_err());
}

#[test]
fn test_teams_telemetry_emit_knob() {
    // Missing knob = rollup emit stays ON (24A per-agent lines unconditional).
    let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
    assert!(config.teams.telemetry_emit);
    let config: KervanConfig =
        serde_json::from_str(r#"{"teams": {"telemetry_emit": false}}"#).unwrap();
    assert!(!config.teams.telemetry_emit);
}

#[test]
fn test_teams_max_upstream_chars_knob() {
    let config: KervanConfig = serde_json::from_str(r#"{"teams": {}}"#).unwrap();
    assert_eq!(config.teams.max_upstream_chars, 8000);
    let config: KervanConfig =
        serde_json::from_str(r#"{"teams": {"max_upstream_chars": 2000}}"#).unwrap();
    assert_eq!(config.teams.max_upstream_chars, 2000);
}

#[test]
fn test_file_not_exist_creates_default() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    assert!(!path.exists());

    let config = load_config_from(&path);
    assert_eq!(config.model, "claude-sonnet-4-20250514");
    assert!(
        config.trust_gate.enabled,
        "fresh install must fail closed (#890)"
    );
    assert!(path.exists(), "config file should be created");

    // Verify the created file is valid JSON with correct defaults
    let content = std::fs::read_to_string(&path).unwrap();
    let parsed: KervanConfig = serde_json::from_str(&content).unwrap();
    assert_eq!(parsed.model, "claude-sonnet-4-20250514");
    assert!(parsed.trust_gate.enabled);
}

#[test]
fn existing_config_omitting_trust_gate_stays_false_across_save_roundtrip() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    std::fs::write(&path, r#"{"model": "claude-opus-4-20250514"}"#).unwrap();

    let loaded = load_config_from(&path);
    assert!(
        !loaded.trust_gate.enabled,
        "upgrades omitting trust_gate must stay shadow mode (#890)"
    );
    save_config_to(&loaded, &path).unwrap();
    let reloaded = load_config_from(&path);
    assert!(!reloaded.trust_gate.enabled);
}

#[test]
fn test_invalid_json_fallback() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    std::fs::write(&path, "not valid json {{{").unwrap();

    let config = load_config_from(&path);
    assert_eq!(config.model, "claude-sonnet-4-20250514");
    assert_eq!(config.max_retries_per_model, 2);
    // #1182: a corrupt existing file must not silently downgrade to the
    // trust-disabled `KervanConfig::default()` — the fallback fails closed.
    assert!(
        config.trust_gate.enabled,
        "corrupt config must fall back with trust enabled (#1182)"
    );
}

#[test]
fn test_missing_fields_filled() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    // Only specify model, missing fallback_models and max_retries_per_model
    std::fs::write(&path, r#"{"model": "claude-opus-4-20250514"}"#).unwrap();

    let config = load_config_from(&path);
    assert_eq!(config.model, "claude-opus-4-20250514");
    assert!(config.fallback_models.is_empty());
    assert_eq!(config.max_retries_per_model, 2);
}

#[test]
fn test_unknown_fields_preserved() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    std::fs::write(
        &path,
        r#"{
            "model": "claude-sonnet-4-20250514",
            "fallback_models": [],
            "max_retries_per_model": 2,
            "future_feature": true,
            "theme": "dark"
        }"#,
    )
    .unwrap();

    let config = load_config_from(&path);
    assert_eq!(config.extra.get("future_feature"), Some(&Value::Bool(true)));
    assert_eq!(
        config.extra.get("theme"),
        Some(&Value::String("dark".to_string()))
    );
}

#[test]
fn test_env_override_model() {
    let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Save and restore so we don't leak global state to other tests.
    let original = std::env::var("ANTHROPIC_MODEL").ok();
    std::env::set_var("ANTHROPIC_MODEL", "claude-opus-4-20250514");
    let mut config = KervanConfig::default();
    apply_env_override(&mut config);
    assert_eq!(config.model, "claude-opus-4-20250514");
    match original {
        Some(v) => std::env::set_var("ANTHROPIC_MODEL", v),
        None => std::env::remove_var("ANTHROPIC_MODEL"),
    }
}

#[test]
fn test_env_override_not_set() {
    let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Save and restore so we don't leak global state to other tests.
    let original = std::env::var("ANTHROPIC_MODEL").ok();
    std::env::remove_var("ANTHROPIC_MODEL");
    let mut config = KervanConfig::default();
    apply_env_override(&mut config);
    assert_eq!(config.model, "claude-sonnet-4-20250514");
    match original {
        Some(v) => std::env::set_var("ANTHROPIC_MODEL", v),
        None => std::env::remove_var("ANTHROPIC_MODEL"),
    }
}

#[test]
fn modify_config_file_and_save_default_seed_trust_gate_enabled() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    let (cfg, ()) = modify_config_file(&path, |c| {
        c.max_turns = Some(3);
        Ok(())
    })
    .unwrap();
    assert_eq!(cfg.max_turns, Some(3));
    assert!(
        cfg.trust_gate.enabled,
        "fresh modify_config_file must fail closed (#890)"
    );
    assert!(path.exists());

    let default_path = dir.path().join("default.json");
    save_default_config_to(&default_path).unwrap();
    assert!(load_config_from(&default_path).trust_gate.enabled);
}
