//! Hermetic integration tests for Dynamic Config Hot-Reload & IPC Mutation (Plan 20C).

use kervan_core::config::{
    apply_config_mutation, bash_max_timeout_ms, max_parallel_tools, reload_config_from_path,
    tool_output_threshold, ConfigMutationError, ConfigReloadError, KervanConfig,
};
use kervan_core::ipc::protocol::{JsonRpcRequest, RequestId};
use kervan_core::ipc::router::{parse_client_method, ClientMethod};
use serde_json::json;
use tempfile::TempDir;

/// Serializes tests that mutate process-global atomics (max_parallel_tools, etc.)
static ATOMIC_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn make_request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: method.to_string(),
        params,
        id: RequestId::Number(1),
    }
}

#[test]
fn test_router_parses_config_reload_and_set() {
    // 1. config.reload with empty object
    let req = make_request("config.reload", json!({}));
    let parsed = parse_client_method(&req).expect("parses config.reload with {}");
    assert_eq!(parsed, ClientMethod::ConfigReload);

    // 2. config.reload with null params
    let req_null = make_request("config.reload", serde_json::Value::Null);
    let parsed_null = parse_client_method(&req_null).expect("parses config.reload with null");
    assert_eq!(parsed_null, ClientMethod::ConfigReload);

    // 3. config.set without confirm (defaults to false)
    let req_set = make_request(
        "config.set",
        json!({
            "key": "max_parallel_tools",
            "value": 16
        }),
    );
    let parsed_set = parse_client_method(&req_set).expect("parses config.set");
    assert_eq!(
        parsed_set,
        ClientMethod::ConfigSet {
            key: "max_parallel_tools".to_string(),
            value: json!(16),
            confirm: false,
        }
    );

    // 4. config.set with confirm: true
    let req_set_confirm = make_request(
        "config.set",
        json!({
            "key": "network.api_timeout_secs",
            "value": 60,
            "confirm": true
        }),
    );
    let parsed_set_confirm =
        parse_client_method(&req_set_confirm).expect("parses config.set with confirm");
    assert_eq!(
        parsed_set_confirm,
        ClientMethod::ConfigSet {
            key: "network.api_timeout_secs".to_string(),
            value: json!(60),
            confirm: true,
        }
    );
}

#[test]
fn test_config_set_updates_in_memory_atomics_and_disk() {
    let _guard = ATOMIC_TEST_LOCK.lock().unwrap();
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut cfg = KervanConfig::default();
    cfg.save_to(&config_path).unwrap();

    // 1. Mutate max_parallel_tools
    let res = apply_config_mutation(&mut cfg, "max_parallel_tools", json!(14), false);
    assert!(res.is_ok());
    assert_eq!(cfg.max_parallel_tools, 14);
    assert_eq!(max_parallel_tools(), 14);

    // Persist to disk and verify atomic read
    cfg.save_to(&config_path).unwrap();
    let disk_content = std::fs::read_to_string(&config_path).unwrap();
    let on_disk: serde_json::Value = serde_json::from_str(&disk_content).unwrap();
    assert_eq!(on_disk["max_parallel_tools"], 14);

    // 2. Mutate bash_max_timeout_ms
    let res = apply_config_mutation(&mut cfg, "bash_max_timeout_ms", json!(720_000), false);
    assert!(res.is_ok());
    assert_eq!(cfg.bash_max_timeout_ms, 720_000);
    assert_eq!(bash_max_timeout_ms(), 720_000);

    // 3. Mutate tool_output_threshold_chars
    let res = apply_config_mutation(
        &mut cfg,
        "tool_output_threshold_chars",
        json!(300_000),
        false,
    );
    assert!(res.is_ok());
    assert_eq!(cfg.tool_output_threshold_chars, 300_000);
    assert_eq!(tool_output_threshold(), 300_000);
}

#[test]
fn test_config_set_dotted_paths_and_coercion() {
    let mut cfg = KervanConfig::default();

    // Dotted path under catalog
    let res = apply_config_mutation(&mut cfg, "catalog.debounce_ms", json!(250), false);
    assert!(res.is_ok());
    assert_eq!(cfg.catalog.debounce_ms, 250);

    // Dotted path under teams
    let res = apply_config_mutation(&mut cfg, "teams.max_team_duration_secs", json!(3600), false);
    assert!(res.is_ok());
    assert_eq!(cfg.teams.max_team_duration_secs, Some(3600));

    // String coercion for numeric field
    let res = apply_config_mutation(&mut cfg, "catalog.max_lag", json!("128"), false);
    assert!(res.is_ok());
    assert_eq!(cfg.catalog.max_lag, 128);

    // Boolean coercion
    let res = apply_config_mutation(&mut cfg, "catalog.search.enabled", json!("true"), false);
    assert!(res.is_ok());
    assert!(cfg.catalog.search.enabled);
}

#[test]
fn test_config_set_security_forbidden_secrets_and_privileged_confirmation() {
    let mut cfg = KervanConfig::default();

    // 1. Secrets are forbidden
    let res = apply_config_mutation(&mut cfg, "api_key", json!("sk-secret"), true);
    assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));

    let res = apply_config_mutation(
        &mut cfg,
        "gateways.telegram.token",
        json!("1234:secret"),
        true,
    );
    assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));

    let res = apply_config_mutation(
        &mut cfg,
        "search.brave_api_key",
        json!("brave-secret"),
        true,
    );
    assert_eq!(res, Err(ConfigMutationError::SecretNotAllowed));

    // 2. Privileged keys require confirm: true
    let res = apply_config_mutation(&mut cfg, "network.api_timeout_secs", json!(90), false);
    assert_eq!(
        res,
        Err(ConfigMutationError::ConfirmationRequired(
            "network.api_timeout_secs".to_string()
        ))
    );

    let res = apply_config_mutation(&mut cfg, "network.api_timeout_secs", json!(90), true);
    assert!(res.is_ok());
    assert_eq!(cfg.network.api_timeout_secs, 90);

    let res = apply_config_mutation(&mut cfg, "permissions.mode", json!("Plan"), false);
    assert_eq!(
        res,
        Err(ConfigMutationError::ConfirmationRequired(
            "permissions.mode".to_string()
        ))
    );

    let res = apply_config_mutation(&mut cfg, "permissions.mode", json!("Plan"), true);
    assert!(res.is_ok());
    assert_eq!(
        cfg.permissions.as_ref().unwrap().mode,
        kervan_core::permissions::manager::PermissionMode::Plan
    );
}

#[test]
fn test_config_set_rejects_invalid_types_without_corrupting_state() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut cfg = KervanConfig {
        max_parallel_tools: 8,
        ..Default::default()
    };
    cfg.save_to(&config_path).unwrap();

    // Trying to assign an incompatible object to a numeric field
    let res = apply_config_mutation(
        &mut cfg,
        "max_parallel_tools",
        json!({"bad": "object"}),
        false,
    );
    assert!(matches!(res, Err(ConfigMutationError::InvalidValue { .. })));

    // State remains uncorrupted
    assert_eq!(cfg.max_parallel_tools, 8);
    let on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(on_disk["max_parallel_tools"], 8);
}

#[test]
fn test_config_reload_reflects_manual_disk_edits() {
    let _guard = ATOMIC_TEST_LOCK.lock().unwrap();
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut running = KervanConfig {
        model: "initial-model".to_string(),
        max_parallel_tools: 4,
        ..Default::default()
    };
    running.save_to(&config_path).unwrap();

    // Simulate an operator manually editing ~/.kervan/config.json with a text editor
    let mut edited = running.clone();
    edited.model = "claude-3-opus-20240229".to_string();
    edited.max_parallel_tools = 12;
    edited.bash_max_timeout_ms = 450_000;
    edited.memory.decay_rate = 0.05;
    edited.save_to(&config_path).unwrap();

    let outcome = reload_config_from_path(&mut running, &config_path).unwrap();
    assert!(outcome.non_reloadable_ignored.is_empty());

    // In-memory struct and live atomics immediately reflect the new values
    assert_eq!(running.model, "claude-3-opus-20240229");
    assert_eq!(running.max_parallel_tools, 12);
    assert_eq!(max_parallel_tools(), 12);
    assert_eq!(running.bash_max_timeout_ms, 450_000);
    assert_eq!(bash_max_timeout_ms(), 450_000);
    assert_eq!(running.memory.decay_rate, 0.05);
}

#[test]
fn test_config_reload_preserves_non_reloadable_state_and_reports_warning() {
    let _guard = ATOMIC_TEST_LOCK.lock().unwrap();
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut running = KervanConfig {
        openai_base_url: Some("https://api.openai.com/v1".to_string()),
        wake: kervan_core::config::WakeConfig {
            webhook_bind: Some("127.0.0.1:9090".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    running.save_to(&config_path).unwrap();

    // Manual edit modifies both reloadable and non-reloadable fields
    let mut edited = running.clone();
    edited.model = "new-model".to_string();
    edited.wake.webhook_bind = Some("127.0.0.1:9999".to_string());
    edited.openai_base_url = Some("https://custom.endpoint.com/v1".to_string());
    edited.save_to(&config_path).unwrap();

    let outcome = reload_config_from_path(&mut running, &config_path).unwrap();

    // Outcome reports non-reloadable fields ignored
    assert_eq!(outcome.non_reloadable_ignored.len(), 2);
    assert!(outcome.non_reloadable_ignored[0].contains("wake.webhook_bind"));
    assert!(outcome.non_reloadable_ignored[1].contains("openai_base_url"));

    // Reloadable field updated
    assert_eq!(running.model, "new-model");

    // Non-reloadable fields kept at active running daemon value
    assert_eq!(running.wake.webhook_bind.as_deref(), Some("127.0.0.1:9090"));
    assert_eq!(
        running.openai_base_url.as_deref(),
        Some("https://api.openai.com/v1")
    );
}

#[test]
fn test_config_reload_fails_on_corrupt_json_without_corrupting_live_state() {
    let _guard = ATOMIC_TEST_LOCK.lock().unwrap();
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut running = KervanConfig {
        model: "stable-model".to_string(),
        max_parallel_tools: 8,
        ..Default::default()
    };
    running.save_to(&config_path).unwrap();

    // Operator introduces a syntax error in the config file
    std::fs::write(&config_path, "{ \"model\": \"broken\", ").unwrap();

    let err = reload_config_from_path(&mut running, &config_path);
    assert!(matches!(err, Err(ConfigReloadError::InvalidJson(_))));

    // Running state remains completely untouched
    assert_eq!(running.model, "stable-model");
    assert_eq!(running.max_parallel_tools, 8);
}

#[test]
fn test_config_set_gateway_snake_leaf_lands_on_renamed_spelling() {
    // The gateway-facing leaves serialize in camelCase (the TS gateway
    // loader reads that spelling only). A snake_case dotted key must be
    // rewritten onto the serialized leaf, or the mutated object carries
    // BOTH spellings and serde rejects the duplicate field on load.
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    // (a) snake spelling under gateways.* applies…
    let mut cfg = KervanConfig::default();
    let res = apply_config_mutation(
        &mut cfg,
        "gateways.whatsapp.dm_policy",
        json!("ignore"),
        false,
    );
    assert!(res.is_ok(), "snake gateway leaf must apply: {res:?}");
    assert_eq!(cfg.gateways.whatsapp.dm_policy, "ignore");

    // …saves in the camelCase spelling only…
    cfg.save_to(&config_path).unwrap();
    let saved_text = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        saved_text.contains("\"dmPolicy\""),
        "serialized leaf is camelCase, got: {saved_text}"
    );
    assert!(
        !saved_text.contains("\"dm_policy\""),
        "snake spelling must not re-emerge beside its rename"
    );

    // …and reloads WITHOUT a duplicate-field error, readable via the
    // camelCase key the TS gateway loader consumes.
    let reloaded = kervan_core::config::load_config_from(&config_path);
    assert_eq!(reloaded.gateways.whatsapp.dm_policy, "ignore");
    let raw: serde_json::Value = serde_json::from_str(&saved_text).unwrap();
    assert_eq!(raw["gateways"]["whatsapp"]["dmPolicy"], "ignore");

    // The telegram/feishu shared leaf normalizes to the same target.
    let mut feishu_cfg = KervanConfig::default();
    let res = apply_config_mutation(
        &mut feishu_cfg,
        "gateways.feishu.allowed_chat_ids",
        json!(["oc_1", "oc_2"]),
        false,
    );
    assert!(res.is_ok(), "shared snake leaf must apply: {res:?}");
    assert_eq!(
        feishu_cfg.gateways.feishu.allowed_chat_ids,
        vec!["oc_1".to_string(), "oc_2".to_string()]
    );

    // (b) the camelCase spelling keeps working untouched.
    let mut camel_cfg = KervanConfig::default();
    let res = apply_config_mutation(
        &mut camel_cfg,
        "gateways.whatsapp.dmPolicy",
        json!("allow"),
        false,
    );
    assert!(res.is_ok(), "camel gateway leaf must apply: {res:?}");
    assert_eq!(camel_cfg.gateways.whatsapp.dm_policy, "allow");

    let res = apply_config_mutation(
        &mut camel_cfg,
        "gateways.telegram.escalation_chat_id",
        json!(777),
        false,
    );
    assert!(res.is_ok());
    assert_eq!(camel_cfg.gateways.telegram.escalation_chat_id, Some(777));
}

/// The daemon owns config.json: a load→mutate→save must not drop the
/// Feishu any-sender opt-in the gateway reads (#1202 review).
#[test]
fn test_allow_any_sender_survives_typed_config_round_trip() {
    let mut cfg: KervanConfig = serde_json::from_value(json!({
        "gateways": {
            "feishu": {
                "allowedChatIds": ["oc_x"],
                "allowAnySender": true
            }
        }
    }))
    .expect("allowAnySender loads");
    assert!(cfg.gateways.feishu.allow_any_sender);

    let res = apply_config_mutation(
        &mut cfg,
        "gateways.feishu.allowAnySender",
        json!(true),
        false,
    );
    assert!(res.is_ok(), "camel gateway leaf must apply: {res:?}");
    assert!(cfg.gateways.feishu.allow_any_sender);

    let saved = serde_json::to_string_pretty(&cfg).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(raw["gateways"]["feishu"]["allowAnySender"], true);
    let reloaded: KervanConfig = serde_json::from_str(&saved).unwrap();
    assert!(reloaded.gateways.feishu.allow_any_sender);
}

#[test]
fn test_config_set_non_gateway_snake_keys_are_not_rewritten() {
    // The leaf-normalization table applies ONLY under gateways.*: every
    // other section keeps its snake_case spelling end to end.
    let mut cfg = KervanConfig::default();
    let res = apply_config_mutation(&mut cfg, "catalog.debounce_ms", json!(400), false);
    assert!(res.is_ok());
    assert_eq!(cfg.catalog.debounce_ms, 400);

    let text = serde_json::to_string(&cfg).unwrap();
    assert!(text.contains("\"debounce_ms\""));
    assert!(!text.contains("\"debounceMs\""));

    // A snake leaf under gateways.* that maps to no rename passes through
    // verbatim too (case-neutral single words never needed a rename).
    let res = apply_config_mutation(&mut cfg, "gateways.web.port", json!(9091), false);
    assert!(res.is_ok());
    assert_eq!(cfg.gateways.web.port, Some(9091));

    // Mutating gateways.web.allowed_roots when cfg.web is already Some(...)
    // must persist on BOTH cfg.web and cfg.gateways.web (#936).
    let res = apply_config_mutation(
        &mut cfg,
        "gateways.web.allowed_roots",
        json!(["/srv/work"]),
        true,
    );
    assert!(res.is_ok(), "unexpected error: {res:?}");
    assert_eq!(cfg.gateways.web.allowed_roots, vec!["/srv/work"]);
    assert_eq!(cfg.web.as_ref().unwrap().allowed_roots, vec!["/srv/work"]);

    // Disk load with top-level web.token + nested gateways.web.allowed_roots
    // preserves both after finalize_config.
    let mut disk_cfg: KervanConfig = serde_json::from_value(json!({
        "web": { "token": "t" },
        "gateways": { "web": { "allowed_roots": ["/srv/disk"] } }
    }))
    .unwrap();
    kervan_core::config::finalize_config(&mut disk_cfg);
    assert_eq!(disk_cfg.web.as_ref().unwrap().token.as_deref(), Some("t"));
    assert_eq!(
        disk_cfg.web.as_ref().unwrap().allowed_roots,
        vec!["/srv/disk"]
    );
    assert_eq!(disk_cfg.gateways.web.allowed_roots, vec!["/srv/disk"]);
}

#[test]
fn test_config_set_trust_gate_enabled_requires_confirm_and_persists() {
    let mut cfg = KervanConfig::default();
    assert!(!cfg.trust_gate.enabled);
    assert_eq!(
        apply_config_mutation(&mut cfg, "trust_gate.enabled", json!(true), false),
        Err(ConfigMutationError::ConfirmationRequired(
            "trust_gate.enabled".to_string()
        ))
    );
    assert!(apply_config_mutation(&mut cfg, "trust_gate.enabled", json!(true), true).is_ok());
    assert!(cfg.trust_gate.enabled);
}
