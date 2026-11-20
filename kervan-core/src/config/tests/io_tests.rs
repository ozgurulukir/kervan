use super::super::*;
use super::config_in;
use tempfile::TempDir;

#[test]
fn test_round_trip() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());

    let mut original = KervanConfig {
        model: "claude-opus-4-20250514".to_string(),
        fallback_models: vec![
            "claude-sonnet-4-20250514".to_string(),
            "claude-3-5-haiku-20241022".to_string(),
        ],
        max_retries_per_model: 3,
        api_type: "anthropic".to_string(),
        max_turns: Some(25),
        max_budget_usd: Some(2.5),
        max_tokens: 8192,
        bash_max_timeout_ms: 450_000,
        max_parallel_tools: 4,
        micro_compact_min_age_secs: 3_600,
        micro_compact_min_chars: 500,
        telemetry_enabled: false,
        mcp_enabled: false,
        mcp_startup_timeout_secs: 5,
        mcp_call_timeout_secs: 60,
        mcp_max_restarts: 3,
        mcp_deferred_tools: false,
        openai_base_url: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        tool_output_threshold_chars: 200_000,
        model_profiles: HashMap::new(),
        primary_profile: None,
        fallback_profiles: Vec::new(),
        teams: TeamsConfig::default(),
        catalog: CatalogConfig::default(),
        wake: WakeConfig::default(),
        extra: {
            let mut m = HashMap::new();
            m.insert(
                "custom_key".to_string(),
                Value::String("custom_value".to_string()),
            );
            m
        },
        ..KervanConfig::default()
    };

    save_config_to(&original, &path).unwrap();
    let loaded = load_config_from(&path);
    // normalize_profiles runs during load_config_from, so normalize original too
    normalize_profiles(&mut original);
    assert_eq!(original, loaded);
}

#[test]
fn test_fixtures_config_default_off_and_roundtrip() {
    // v1 (24D D1a): fixture loop is OFF until pilots land.
    let config = KervanConfig::default();
    assert!(!config.fixtures.enabled);
    assert!(config.fixtures.dir.is_none());

    // Section parses from JSON and drives the knobs.
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());
    std::fs::write(
        &path,
        r#"{"fixtures":{"enabled":true,"dir":"/tmp/fixture-pilots"}}"#,
    )
    .unwrap();
    let loaded = load_config_from(&path);
    assert!(loaded.fixtures.enabled);
    assert_eq!(loaded.fixtures.dir.as_deref(), Some("/tmp/fixture-pilots"));

    // Roundtrip preserves the section (same idiom as the teams test).
    let original = KervanConfig {
        fixtures: FixturesConfig {
            enabled: true,
            dir: Some("/tmp/fixture-pilots".to_string()),
        },
        ..Default::default()
    };
    save_config_to(&original, &path).unwrap();
    let loaded = load_config_from(&path);
    assert_eq!(original.fixtures, loaded.fixtures);
}

#[test]
fn test_auto_migrate_old_format() {
    let dir = TempDir::new().unwrap();
    let path = config_in(dir.path());

    // Old-format config: only model + fallback_models (no model_profiles)
    std::fs::write(
        &path,
        r#"{
            "model": "claude-sonnet-4-20250514",
            "fallback_models": ["claude-3-5-haiku-20241022", "claude-opus-4-20250514"],
            "api_type": "anthropic",
            "context_window": 200000
        }"#,
    )
    .unwrap();

    let config = load_config_from(&path);

    // primary_profile should be set
    assert_eq!(config.primary_profile.as_deref(), Some("primary"));

    // model_profiles should contain "primary" + 2 fallbacks
    assert_eq!(config.model_profiles.len(), 3);
    assert!(config.model_profiles.contains_key("primary"));
    assert!(config.model_profiles.contains_key("fallback_0"));
    assert!(config.model_profiles.contains_key("fallback_1"));

    // fallback_profiles should list the fallback names
    assert_eq!(config.fallback_profiles, vec!["fallback_0", "fallback_1"]);

    // Primary profile should carry the model name
    let primary = config.model_profiles.get("primary").unwrap();
    assert_eq!(primary.model, "claude-sonnet-4-20250514");
    assert_eq!(primary.api_type, "anthropic");
    assert_eq!(primary.context_window, 200_000);

    // Fallback profiles should inherit api_type from primary
    let fb0 = config.model_profiles.get("fallback_0").unwrap();
    assert_eq!(fb0.model, "claude-3-5-haiku-20241022");
    assert_eq!(fb0.api_type, "anthropic");

    let fb1 = config.model_profiles.get("fallback_1").unwrap();
    assert_eq!(fb1.model, "claude-opus-4-20250514");
    assert_eq!(fb1.api_type, "anthropic");
}

#[test]
fn test_invalid_path_is_directory() {
    let dir = TempDir::new().unwrap();
    // Path points to a directory, not a file. std::fs::read_to_string will fail with EISDIR/permission error.
    let path = dir.path();

    let config = load_config_from(path);
    let mut expected = KervanConfig::default();
    normalize_profiles(&mut expected);
    sync_profiles_to_legacy(&mut expected);
    assert_eq!(config, expected);
}

#[test]
fn test_invalid_path_unwritable_parent() {
    let dir = TempDir::new().unwrap();
    let dummy_file = dir.path().join("dummy_file");
    std::fs::write(&dummy_file, "content").unwrap();

    // Path is inside dummy_file (which is a file, not a directory)
    let invalid_path = dummy_file.join("config.json");

    // std::fs::read_to_string will return NotFound or NotADirectory depending on OS,
    // and attempting to create/save default config will fail.
    let config = load_config_from(&invalid_path);
    let mut expected = KervanConfig::default();
    normalize_profiles(&mut expected);
    sync_profiles_to_legacy(&mut expected);
    assert_eq!(config, expected);
}

#[test]
fn save_config_is_atomic_and_leaves_no_temp_file() {
    let dir = std::env::temp_dir().join("kervan-config-atomic-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.json");

    let mut cfg = KervanConfig::default();
    cfg.extra.insert(
        "permissions".to_string(),
        serde_json::json!({"mode": "Default", "always_allow_rules": {"user": []}}),
    );
    cfg.save_to(&path).expect("save succeeds");
    cfg.save_to(&path).expect("re-save succeeds");

    // The temp file must be renamed away, never left behind.
    assert!(!dir.join("config.json.tmp").exists());
    let on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(on_disk["permissions"]["mode"], "Default");
    let _ = std::fs::remove_dir_all(&dir);
}
