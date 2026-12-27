//! Integration tests for Plan 20B: Config Schema Typing & Operational Knobs.

use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

use kervan_core::config::{
    load_config_from, save_config_to, CatalogSearchConfig, FeishuConfig, GatewaysConfig,
    ImageConfig, KervanConfig, NetworkConfig, SearchConfig, TelegramConfig, WebConfig,
    WhatsAppConfig,
};
use kervan_core::engine::memory::decay::{DecayConfig, DecisionExtractionConfig};
use kervan_core::engine::memory::MemoryStore;
use kervan_core::permissions::manager::{
    PermissionMode, PermissionRule, ToolPermissionContext, ToolPermissionRulesBySource,
};
use kervan_core::permissions::persist_context_to_config_at;
use kervan_core::tools::builtins::image_edit_tool::ImageEditTool;
use kervan_core::tools::builtins::image_gen_tool::ImageGenTool;
use kervan_core::tools::builtins::memory_search_tool::MemorySearchTool;
use kervan_core::tools::builtins::web_search_tool::WebSearchTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};
use serde_json::{json, Value};

struct NoopProgress;
#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

fn make_ctx(dir: &std::path::Path) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: dir.to_path_buf(),
        model: "test-model".into(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 100_000,
        auto_compact_threshold_ratio: 0.8,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

#[tokio::test]
async fn test_schema_typing_full_roundtrip() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let mut rules: ToolPermissionRulesBySource = HashMap::new();
    rules.insert(
        "Bash".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("cargo test".to_string()),
        }],
    );

    let permissions_ctx = ToolPermissionContext {
        mode: PermissionMode::BypassPermissions,
        always_allow_rules: rules,
        additional_search_dirs: vec!["/custom/search".to_string()],
        additional_write_dirs: vec!["/custom/write".to_string()],
        ..Default::default()
    };

    let memory_cfg = DecayConfig {
        decay_rate: 0.95,
        recall_boost: 0.15,
        confirm_boost: 0.35,
        reject_penalty: 0.25,
        archive_threshold: 0.1,
        max_entries: 500,
        cleanup_interval_hours: 12,
        prompt_char_budget: 8000,
        decision_extraction: DecisionExtractionConfig {
            enabled: false,
            min_importance: 0.6,
        },
        temporal_enabled: false,
        write_policy: Default::default(),
        prompt_recall_boost: false,
        relevant_prefetch: false,
        endpoint_repeat: false,
        experience_distillation: false,
        consolidation_interval_hours: 0,
        proposals: false,
    };

    let gateways_cfg = GatewaysConfig {
        telegram: TelegramConfig {
            token: Some("bot-token-123".to_string()),
            allowed_chat_ids: vec![111, 222],
            proxy: Some("socks5://proxy.local:1080".to_string()),
            ..Default::default()
        },
        feishu: FeishuConfig {
            app_id: Some("cli_app_id".to_string()),
            app_secret: Some("cli_app_secret".to_string()),
            allowed_chat_ids: vec!["oc_test_chat".to_string()],
            ..Default::default()
        },
        whatsapp: WhatsAppConfig {
            enabled: true,
            phone_number: Some("+1234567890".to_string()),
            allow_from: vec!["+1234567890".to_string()],
            dm_policy: "allow".to_string(),
            group_policy: "ignore".to_string(),
            max_queue_size: 50,
            reconnect_max_ms: 10_000,
            shared_session_id: "wa-session".to_string(),
            media_enabled: true,
            media_max_size_mb: 16,
            proxy: Some("http://proxy.local:8080".to_string()),
        },
        web: WebConfig {
            token: Some("secret-token".to_string()),
            host: Some("127.0.0.1".to_string()),
            port: Some(8080),
            allowed_roots: vec!["/srv/work".to_string()],
        },
    };

    let search_cfg = SearchConfig {
        brave_api_key: Some("brave-key-xyz".to_string()),
        timeout_secs: Some(45),
    };

    let image_cfg = ImageConfig {
        api_key: Some("img-key-xyz".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model: Some("dall-e-3".to_string()),
        timeout_secs: Some(90),
    };

    let network_cfg = NetworkConfig {
        proxy: Some("http://proxy.network:3128".to_string()),
        http1_only: true,
        api_timeout_secs: 450,
    };

    let mut extra = HashMap::new();
    extra.insert(
        "operator_note".to_string(),
        Value::String("do not delete".to_string()),
    );

    let mut original = KervanConfig {
        model: "claude-sonnet-4-20250514".to_string(),
        permissions: Some(permissions_ctx.clone()),
        memory: memory_cfg.clone(),
        gateways: gateways_cfg.clone(),
        search: search_cfg.clone(),
        image: image_cfg.clone(),
        network: network_cfg.clone(),
        extra: extra.clone(),
        ..KervanConfig::default()
    };
    original.teams.max_team_duration_secs = Some(1200);
    original.catalog.debounce_ms = 500;
    original.catalog.max_lag = 20_000;
    original.catalog.search = CatalogSearchConfig {
        enabled: true,
        provider: Some("openai".to_string()),
        max_doc_bytes: 32_768,
    };

    save_config_to(&original, &config_path).unwrap();

    let loaded = load_config_from(&config_path);

    // Verify all typed fields deserialized cleanly
    assert_eq!(loaded.permissions, Some(permissions_ctx));
    assert_eq!(loaded.memory.decay_rate, 0.95);
    assert_eq!(loaded.memory.prompt_char_budget, 8000);
    assert!(!loaded.memory.decision_extraction.enabled);
    assert_eq!(loaded.memory.decision_extraction.min_importance, 0.6);
    assert_eq!(
        loaded.gateways.telegram.token.as_deref(),
        Some("bot-token-123")
    );
    assert_eq!(loaded.gateways.telegram.allowed_chat_ids, vec![111, 222]);
    assert_eq!(
        loaded.gateways.telegram.proxy.as_deref(),
        Some("socks5://proxy.local:1080")
    );
    assert_eq!(
        loaded.telegram.as_ref().unwrap().token.as_deref(),
        Some("bot-token-123")
    );
    assert_eq!(
        loaded.telegram.as_ref().unwrap().proxy.as_deref(),
        Some("socks5://proxy.local:1080")
    );
    assert_eq!(loaded.gateways.feishu.app_id.as_deref(), Some("cli_app_id"));
    assert_eq!(
        loaded.gateways.whatsapp.phone_number.as_deref(),
        Some("+1234567890")
    );
    assert_eq!(loaded.gateways.web.port, Some(8080));
    assert_eq!(
        loaded.search.brave_api_key.as_deref(),
        Some("brave-key-xyz")
    );
    assert_eq!(loaded.search.timeout_secs, Some(45));
    assert_eq!(loaded.image.api_key.as_deref(), Some("img-key-xyz"));
    assert_eq!(loaded.image.model.as_deref(), Some("dall-e-3"));
    assert_eq!(loaded.image.timeout_secs, Some(90));
    assert_eq!(
        loaded.network.proxy.as_deref(),
        Some("http://proxy.network:3128")
    );
    assert!(loaded.network.http1_only);
    assert_eq!(loaded.network.api_timeout_secs, 450);
    assert_eq!(loaded.teams.max_team_duration_secs, Some(1200));
    assert_eq!(loaded.catalog.debounce_ms, 500);
    assert_eq!(loaded.catalog.max_lag, 20_000);
    assert!(loaded.catalog.search.enabled);
    assert_eq!(loaded.catalog.search.max_doc_bytes, 32_768);

    // Verify extra custom keys were preserved
    assert_eq!(
        loaded.extra.get("operator_note"),
        Some(&Value::String("do not delete".to_string()))
    );
}

#[tokio::test]
async fn test_legacy_config_missing_sections_gets_defaults() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    // Minimal config without any of the new sections
    let legacy_json = r#"{
        "model": "claude-sonnet-4-20250514",
        "api_type": "anthropic"
    }"#;
    std::fs::write(&config_path, legacy_json).unwrap();

    let loaded = load_config_from(&config_path);

    assert_eq!(loaded.network.api_timeout_secs, 300);
    assert!(!loaded.network.http1_only);
    assert_eq!(loaded.network.proxy, None);
    assert_eq!(loaded.memory.decay_rate, 0.99);
    assert_eq!(loaded.memory.prompt_char_budget, 6000);
    assert!(loaded.memory.decision_extraction.enabled);
    assert_eq!(loaded.memory.decision_extraction.min_importance, 0.85);
    assert_eq!(loaded.memory, DecayConfig::default());
    assert!(loaded.memory.temporal_enabled);
    assert_eq!(loaded.memory.write_policy.as_str(), "assist");
    assert_eq!(loaded.memory.consolidation_interval_hours, 24);
    assert!(loaded.memory.proposals);
    assert_eq!(loaded.teams.max_team_duration_secs, Some(1800));
    assert_eq!(loaded.catalog.debounce_ms, 300);
    assert_eq!(loaded.catalog.max_lag, 10_000);
    assert!(!loaded.catalog.search.enabled);
    assert_eq!(loaded.search.brave_api_key, None);
    assert_eq!(loaded.image.api_key, None);
    assert_eq!(loaded.permissions, None);
}

#[tokio::test]
async fn test_memory_wave_defaults_for_absent_and_empty_sections() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    for (label, json) in [
        (
            "absent memory key",
            r#"{"model": "claude-sonnet-4-20250514"}"#,
        ),
        ("empty memory block", r#"{"memory": {}}"#),
    ] {
        std::fs::write(&config_path, json).unwrap();
        let loaded = load_config_from(&config_path);
        assert_eq!(loaded.memory, DecayConfig::default(), "{label}");
        assert!(loaded.memory.temporal_enabled, "{label}");
        assert_eq!(loaded.memory.write_policy.as_str(), "assist", "{label}");
        assert!(loaded.memory.prompt_recall_boost, "{label}");
        assert!(loaded.memory.relevant_prefetch, "{label}");
        assert!(loaded.memory.endpoint_repeat, "{label}");
        assert!(loaded.memory.experience_distillation, "{label}");
        assert_eq!(loaded.memory.consolidation_interval_hours, 24, "{label}");
        assert!(loaded.memory.proposals, "{label}");
    }

    std::fs::write(&config_path, r#"{"memory": {"proposals": false}}"#).unwrap();
    let loaded = load_config_from(&config_path);
    assert!(!loaded.memory.proposals);
    assert_eq!(loaded.memory.consolidation_interval_hours, 24);
}

#[tokio::test]
async fn test_gateways_bidirectional_sync() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    // Legacy config specifying top-level telegram and feishu
    let json = r#"{
        "model": "test-model",
        "telegram": {
            "token": "tok_123",
            "allowedChatIds": [999]
        },
        "feishu": {
            "allowedChatIds": ["oc_123"]
        }
    }"#;
    std::fs::write(&config_path, json).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(loaded.gateways.telegram.token.as_deref(), Some("tok_123"));
    assert_eq!(loaded.gateways.telegram.allowed_chat_ids, vec![999]);
    assert_eq!(loaded.gateways.feishu.allowed_chat_ids, vec!["oc_123"]);

    // Saving and reloading keeps them synchronized
    let saved_path = dir.path().join("config_saved.json");
    save_config_to(&loaded, &saved_path).unwrap();
    let reloaded = load_config_from(&saved_path);
    assert_eq!(reloaded.gateways.telegram.token.as_deref(), Some("tok_123"));
    assert_eq!(
        reloaded.telegram.as_ref().unwrap().token.as_deref(),
        Some("tok_123")
    );
}

#[tokio::test]
async fn test_persist_context_updates_typed_permissions() {
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");

    let initial = KervanConfig {
        model: "test-model".to_string(),
        ..KervanConfig::default()
    };
    save_config_to(&initial, &config_path).unwrap();

    let mut rules = HashMap::new();
    rules.insert(
        "FileWrite".to_string(),
        vec![PermissionRule {
            tool_name: "FileWrite".to_string(),
            rule_content: Some("*.rs".to_string()),
        }],
    );
    let new_ctx = ToolPermissionContext {
        mode: PermissionMode::BypassPermissions,
        always_allow_rules: rules,
        additional_search_dirs: vec!["/test/dir".to_string()],
        additional_write_dirs: vec![],
        ..Default::default()
    };

    persist_context_to_config_at(&config_path, &new_ctx).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(loaded.permissions, Some(new_ctx));
    // Verify extra does not contain stale permissions
    assert!(!loaded.extra.contains_key("permissions"));
}

#[tokio::test]
async fn test_memory_search_uses_in_memory_decay_config() {
    let dir = TempDir::new().unwrap();
    let memory_file = dir.path().join("memory.jsonl");

    let store = Arc::new(MemoryStore::load_with_path(memory_file));
    let custom_decay = DecayConfig {
        decay_rate: 0.88,
        recall_boost: 0.42,
        confirm_boost: 0.5,
        reject_penalty: 0.3,
        archive_threshold: 0.2,
        max_entries: 100,
        cleanup_interval_hours: 6,
        prompt_char_budget: 4000,
        decision_extraction: DecisionExtractionConfig::default(),
        temporal_enabled: false,
        write_policy: Default::default(),
        prompt_recall_boost: false,
        relevant_prefetch: false,
        endpoint_repeat: false,
        experience_distillation: false,
        consolidation_interval_hours: 0,
        proposals: false,
    };
    store.set_decay_config(custom_decay.clone());

    // Verify getter returns the configured in-memory decay config
    assert_eq!(store.decay_config().decay_rate, 0.88);
    assert_eq!(store.decay_config().recall_boost, 0.42);

    let tool = MemorySearchTool::new(Arc::clone(&store));
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;

    // Call memory search tool
    let res = tool
        .call(json!({"query": "anything"}), &ctx, &progress)
        .await
        .unwrap();
    assert_eq!(res.data["count"], 0);
}

#[tokio::test]
async fn test_web_search_and_image_tools_config_resolution() {
    let search_cfg = SearchConfig {
        brave_api_key: Some("config-brave-api-key".to_string()),
        timeout_secs: Some(15),
    };
    let web_tool = WebSearchTool::with_config(Some(&search_cfg));
    assert_eq!(web_tool.name(), "WebSearchTool");

    let image_cfg = ImageConfig {
        api_key: Some("config-img-key".to_string()),
        base_url: Some("https://mock.image.api".to_string()),
        model: Some("custom-diffusion".to_string()),
        timeout_secs: Some(25),
    };
    let gen_tool = ImageGenTool::with_config(Some(image_cfg.clone()));
    assert_eq!(gen_tool.name(), "ImageGenerator");

    let edit_tool = ImageEditTool::with_config(Some(image_cfg));
    assert_eq!(edit_tool.name(), "ImageEditor");
}

#[tokio::test]
async fn test_team_wall_clock_timeout_enforcement() {
    use kervan_core::api::protocol::ApiClientConfig;
    use kervan_core::api::unified::UnifiedClient;
    use kervan_core::engine::team::executor::TeamExecutor;
    use kervan_core::engine::team::types::{SubAgent, TeamBudget, TeamMode};
    use kervan_core::engine::team::TeamConfig;

    let dir = TempDir::new().unwrap();
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let kit = kervan_core::engine::kit::HeadlessEngineKit::for_test();
    let executor = TeamExecutor::new(
        api_client,
        vec![],
        dir.path().to_path_buf(),
        "test-model".to_string(),
        kit,
    );

    let mut team = executor
        .create_team("Timeout Team".to_string(), TeamConfig::default())
        .await
        .unwrap();
    team.mode = TeamMode::Sequence;
    team.budget = Some(TeamBudget {
        max_cost_usd: None,
        max_tokens: None,
        max_time_secs: Some(0),
    });
    team.add_agent(SubAgent::new("agent-timeout", "do something long"))
        .expect("unique agent id");

    let result = executor.execute(team).await;
    assert!(!result.success);
    assert!(result.error.unwrap().contains("timed out after 0s"));
}

#[tokio::test]
async fn test_telegram_escalation_chat_id_survives_config_rewrites() {
    // issue #159 follow-up: the TS gateway writes the camelCase
    // `escalationChatId` key; the typed TelegramConfig must preserve it
    // across the daemon's load->mutate->save rewrites (permission persist,
    // telemetry toggle, system config set) in the SAME spelling, or the
    // gateway silently loses the knob.
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");
    let gateway_json = r#"{
        "model": "test-model",
        "telegram": {
            "token": "tok_123",
            "allowedChatIds": [111],
            "escalationChatId": 777
        }
    }"#;
    std::fs::write(&config_path, gateway_json).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(loaded.gateways.telegram.escalation_chat_id, Some(777));
    assert_eq!(
        loaded.telegram.as_ref().unwrap().escalation_chat_id,
        Some(777)
    );

    // Production rewrite path: permission persist must keep the knob.
    persist_context_to_config_at(&config_path, &ToolPermissionContext::default()).unwrap();
    let reloaded = load_config_from(&config_path);
    assert_eq!(reloaded.gateways.telegram.escalation_chat_id, Some(777));

    // The saved spelling must stay camelCase so the TS gateway keeps
    // reading it (rename, not alias).
    let saved_text = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        saved_text.contains("\"escalationChatId\""),
        "daemon-side saves must keep the camelCase key the gateway reads"
    );
}

#[tokio::test]
async fn test_telegram_allowlist_survives_config_rewrites() {
    // The TS Telegram gateway loader reads only camelCase
    // `allowedChatIds`; the typed field must rename to it (keeping the
    // snake_case spelling as a read alias) so daemon-side load->mutate->save
    // rewrites never convert the key and empty the allowlist.
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");
    let gateway_json = r#"{
        "model": "test-model",
        "telegram": {
            "token": "tok_123",
            "allowedChatIds": [111, 222]
        }
    }"#;
    std::fs::write(&config_path, gateway_json).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(loaded.gateways.telegram.allowed_chat_ids, vec![111, 222]);

    persist_context_to_config_at(&config_path, &ToolPermissionContext::default()).unwrap();
    let reloaded = load_config_from(&config_path);
    assert_eq!(
        reloaded.gateways.telegram.allowed_chat_ids,
        vec![111, 222],
        "allowlist must survive the production rewrite path"
    );

    let saved_text = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        saved_text.contains("\"allowedChatIds\""),
        "daemon-side saves must keep the camelCase key the gateway reads"
    );
    assert!(
        !saved_text.contains("\"allowed_chat_ids\""),
        "snake_case spelling must not re-emerge in saves"
    );
}

#[tokio::test]
async fn test_feishu_gateway_fields_survive_config_rewrites() {
    // The TS Feishu gateway loader reads camelCase appId/appSecret/
    // allowedChatIds only; daemon-side rewrites must keep those spellings.
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");
    let gateway_json = r#"{
        "model": "test-model",
        "feishu": {
            "appId": "cli_test_app",
            "appSecret": "shush",
            "allowedChatIds": ["oc_chat_a", "oc_chat_b"]
        }
    }"#;
    std::fs::write(&config_path, gateway_json).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(
        loaded.gateways.feishu.allowed_chat_ids,
        vec!["oc_chat_a".to_string(), "oc_chat_b".to_string()]
    );
    assert_eq!(
        loaded.gateways.feishu.app_id.as_deref(),
        Some("cli_test_app")
    );

    persist_context_to_config_at(&config_path, &ToolPermissionContext::default()).unwrap();
    let reloaded = load_config_from(&config_path);
    assert_eq!(
        reloaded.gateways.feishu.allowed_chat_ids,
        vec!["oc_chat_a".to_string(), "oc_chat_b".to_string()]
    );
    assert_eq!(
        reloaded.gateways.feishu.app_id.as_deref(),
        Some("cli_test_app")
    );
    assert_eq!(
        reloaded.gateways.feishu.app_secret.as_deref(),
        Some("shush")
    );

    let saved_text = std::fs::read_to_string(&config_path).unwrap();
    for key in ["\"appId\"", "\"appSecret\"", "\"allowedChatIds\""] {
        assert!(
            saved_text.contains(key),
            "daemon-side saves must keep the camelCase key {key} the gateway reads"
        );
    }
    for key in ["\"app_id\"", "\"app_secret\"", "\"allowed_chat_ids\""] {
        assert!(
            !saved_text.contains(key),
            "snake_case spelling must not re-emerge in saves ({key})"
        );
    }
}

#[tokio::test]
async fn test_whatsapp_gateway_fields_survive_config_rewrites() {
    // The TS WhatsApp gateway loader reads camelCase keys only; daemon-side
    // rewrites must not convert them to snake_case (which would silently
    // reset allowFrom, policies, and knobs to defaults).
    let dir = TempDir::new().unwrap();
    let config_path = dir.path().join("config.json");
    let gateway_json = r#"{
        "model": "test-model",
        "whatsapp": {
            "enabled": true,
            "phoneNumber": "+15550001111",
            "allowFrom": ["+15550002222"],
            "dmPolicy": "allow",
            "groupPolicy": "ignore",
            "maxQueueSize": 77,
            "reconnectMaxMs": 12345,
            "sharedSessionId": "wa-shared",
            "mediaEnabled": false,
            "mediaMaxSizeMb": 24
        }
    }"#;
    std::fs::write(&config_path, gateway_json).unwrap();

    let loaded = load_config_from(&config_path);
    assert_eq!(
        loaded.gateways.whatsapp.allow_from,
        vec!["+15550002222".to_string()]
    );
    assert_eq!(loaded.gateways.whatsapp.dm_policy, "allow");

    persist_context_to_config_at(&config_path, &ToolPermissionContext::default()).unwrap();
    let reloaded = load_config_from(&config_path);
    assert_eq!(
        reloaded.gateways.whatsapp.phone_number.as_deref(),
        Some("+15550001111")
    );
    assert_eq!(
        reloaded.gateways.whatsapp.allow_from,
        vec!["+15550002222".to_string()]
    );
    assert_eq!(reloaded.gateways.whatsapp.dm_policy, "allow");
    assert_eq!(reloaded.gateways.whatsapp.group_policy, "ignore");
    assert_eq!(reloaded.gateways.whatsapp.max_queue_size, 77);
    assert_eq!(reloaded.gateways.whatsapp.reconnect_max_ms, 12_345);
    assert_eq!(reloaded.gateways.whatsapp.shared_session_id, "wa-shared");
    assert!(!reloaded.gateways.whatsapp.media_enabled);
    assert_eq!(reloaded.gateways.whatsapp.media_max_size_mb, 24);

    let saved_text = std::fs::read_to_string(&config_path).unwrap();
    for key in [
        "\"phoneNumber\"",
        "\"allowFrom\"",
        "\"dmPolicy\"",
        "\"groupPolicy\"",
        "\"maxQueueSize\"",
        "\"reconnectMaxMs\"",
        "\"sharedSessionId\"",
        "\"mediaEnabled\"",
        "\"mediaMaxSizeMb\"",
    ] {
        assert!(
            saved_text.contains(key),
            "daemon-side saves must keep the camelCase key {key} the gateway reads"
        );
    }
    for key in [
        "\"phone_number\"",
        "\"allow_from\"",
        "\"dm_policy\"",
        "\"group_policy\"",
        "\"max_queue_size\"",
        "\"reconnect_max_ms\"",
        "\"shared_session_id\"",
        "\"media_enabled\"",
        "\"media_max_size_mb\"",
    ] {
        assert!(
            !saved_text.contains(key),
            "snake_case spelling must not re-emerge in saves ({key})"
        );
    }
}
