//! PBT: Property 5 — Project instructions injection
//!
//! **Validates: Requirements 2.2, 2.5**
//!
//! For any non-empty file content written to KERVAN.md, the system prompt
//! built by build_system_prompt should contain that content.

use proptest::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::query_engine::{
    build_system_prompt, load_project_instructions_with_caps_in, QueryLoopConfig, ThinkingConfig,
};

/// Hermetic loader: inject `None` for the user-level global layer (#1092)
/// so a developer's real `~/.kervan/AGENTS.md` can never spend the shared
/// budget first and starve the trio these properties assert on. Caps are
/// the production defaults.
fn load_hermetic(cwd: &std::path::Path) -> Option<String> {
    load_project_instructions_with_caps_in(
        cwd,
        None,
        kervan_core::config::project_instructions_max_file_bytes(),
        kervan_core::config::project_instructions_max_total_bytes(),
    )
}

/// Strategy for generating non-empty, non-whitespace-only instruction content.
fn instruction_content_strategy() -> impl Strategy<Value = String> {
    prop::string::string_regex("[A-Za-z0-9 _.,:;!?\\-]{1,200}")
        .unwrap()
        .prop_filter("non-empty after trim", |s| !s.trim().is_empty())
}

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(50))]

    /// Property 5: For any non-empty file content, the system prompt should
    /// contain that content under the project instructions header.
    #[test]
    fn project_instructions_injected_into_system_prompt(
        content in instruction_content_strategy(),
    ) {
        let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);

        let config = QueryLoopConfig {
            api_client: make_api_client(),
            expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            tools: vec![],
            model: "test-model".to_string(),
            max_turns: None,
            cwd: PathBuf::from("/tmp"),
            custom_system_prompt: None,
            append_system_prompt: None,
            project_instructions: Some(content.clone()),
            git_info: None,
            thinking_config: ThinkingConfig::Disabled,
            abort_rx,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 2,
            context_window: 200_000,
            telemetry: None,
            evolution: None,
            auto_compact_threshold_ratio: 0.7,
            token_counter: Arc::new(tokio::sync::Mutex::new(kervan_core::engine::token_counter::TokenCounter::new(200_000, 0.7))),
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            compact_fail_count: 0,
            recent_messages_for_rules: vec![],
            file_cache: None,
            tool_result_store: None,
            initial_budget: None,
            cached_rules_raw: vec![],
            adaptive_compact: kervan_core::engine::query_engine::AdaptiveCompactTracker::new(),
            tool_health: std::sync::Arc::new(kervan_core::engine::tool_health::ToolHealthTracker::new()),
            permission: None,
            max_budget_usd: None,
            max_tokens_budget: None,
            max_tokens: 16_384,
            micro_compact: kervan_core::engine::query_engine::MicroCompactConfig::default(),
            sessions_dir: None,
            api_timeout_secs: 300,
            locality: kervan_core::tools::trait_def::ExecutionLocality::Local,
            caller_node_urn: None,
        };

        let system = build_system_prompt(&config);
        prop_assert!(system.is_some(), "System prompt should not be None");

        let blocks = system.unwrap();
        prop_assert!(!blocks.is_empty(), "System prompt blocks should not be empty");

        let text = blocks[0]["text"].as_str().unwrap_or("");

        // The system prompt must contain the project instructions header
        prop_assert!(
            text.contains("# Project Instructions"),
            "System prompt should contain the project instructions header"
        );

        // The system prompt must contain the actual content
        prop_assert!(
            text.contains(&content),
            "System prompt should contain the instruction content: '{}'", content
        );
    }

    /// Property 5 (file round-trip): For any non-empty content written to
    /// KERVAN.md, the hermetic loader returns that content.
    #[test]
    fn project_instructions_loaded_from_file(
        content in instruction_content_strategy(),
    ) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), &content).unwrap();

        let loaded = load_hermetic(dir.path());
        prop_assert!(loaded.is_some(), "Should load non-empty file");
        prop_assert!(loaded.unwrap().contains(&content));
    }

    /// Property 5 (no shadowing): When both files exist with non-empty content,
    /// both are loaded without shadowing (#508).
    #[test]
    fn both_instructions_loaded_without_shadowing(
        priority_content in instruction_content_strategy(),
        fallback_content in instruction_content_strategy(),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), &priority_content).unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), &fallback_content).unwrap();

        let loaded = load_hermetic(dir.path());
        prop_assert!(loaded.is_some());
        let loaded_str = loaded.unwrap();
        prop_assert!(loaded_str.contains(&priority_content));
        prop_assert!(loaded_str.contains(&fallback_content));
    }
}
