use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::brand_home::test_env::HomeEnv;
use crate::engine::memory::{MemoryCategory, MemoryStore};
use crate::engine::query_engine::{MicroCompactConfig, QueryEngineConfig, ThinkingConfig};
use crate::permissions::manager::{PermissionManager, PermissionMode, ToolPermissionContext};
use crate::permissions::{GrantedSearchDirs, GrantedWriteDirs, PermissionBridge};
use crate::tools::registry::ToolRegistry;
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use serde_json::Value;
use std::path::PathBuf;

struct Fake {
    name: &'static str,
}

#[async_trait::async_trait]
impl Tool for Fake {
    fn name(&self) -> &str {
        self.name
    }
    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".into(),
            properties: None,
            required: None,
            description: None,
        }
    }
    fn prompt(&self) -> String {
        format!("tool {}", self.name)
    }
    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            data: serde_json::json!({}),
            is_error: false,
        })
    }
}

fn fake(name: &'static str) -> Arc<dyn Tool> {
    Arc::new(Fake { name })
}

fn base_config() -> QueryEngineConfig {
    QueryEngineConfig {
        cwd: PathBuf::from("/tmp"),
        tools: vec![fake("A"), fake("B")],
        excluded_tools: vec![],
        tool_registry: None,
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            api_path: None,
        })),
        model: "test-model".to_string(),
        thinking_config: ThinkingConfig::Disabled,
        max_turns: None,
        max_budget_usd: None,
        custom_system_prompt: None,
        append_system_prompt: Some("BASE".to_string()),
        session_id: None,
        fallback_models: vec![],
        max_retries_per_model: 1,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        max_tokens: 16_384,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: None,
        services: EngineServices {
            // #1098: hermetic construction — the project trio without the
            // real state-root global layer.
            project_instructions_loader: Some(Arc::new(|cwd| {
                crate::engine::api_builder::load_project_instructions_with_caps_in(
                    cwd,
                    None,
                    crate::config::project_instructions_max_file_bytes(),
                    crate::config::project_instructions_max_total_bytes(),
                )
            })),
            ..EngineServices::default()
        },
        micro_compact: MicroCompactConfig::default(),
        api_timeout_secs: 300,
    }
}

fn no_budget() -> PerQueryParams {
    PerQueryParams {
        initial_budget: None,
    }
}

fn tool_names(config: &QueryLoopConfig) -> Vec<&str> {
    config.tools.iter().map(|t| t.name()).collect()
}

#[tokio::test]
async fn static_tools_exclusion_filters_the_snapshot() {
    let mut config = base_config();
    config.excluded_tools = vec!["B".to_string()];
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(tool_names(&loop_config), vec!["A"]);
}

#[tokio::test]
async fn registry_snapshot_without_excluded_tools() {
    let mut config = base_config();
    config.tools = vec![];
    config.excluded_tools = vec!["B".to_string()];
    config.tool_registry = Some(ToolRegistry::new(vec![fake("A"), fake("B")]));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(tool_names(&loop_config), vec!["A"]);
}

#[tokio::test]
async fn memory_fragment_joins_the_base_prompt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(MemoryStore::load_with_path(dir.path().join("memory.jsonl")));
    store
        .add(
            "prefers concise answers".to_string(),
            MemoryCategory::Preference,
            "test".to_string(),
        )
        .await
        .expect("add memory");
    let mut config = base_config();
    config.services.memory_store = Some(store);
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    assert!(
        prompt.starts_with("BASE\n\n"),
        "unexpected prompt: {prompt}"
    );
    assert!(prompt.contains("prefers concise answers"), "{prompt}");
}

fn test_bridge(interactive: bool) -> PermissionBridge {
    let manager = Arc::new(tokio::sync::RwLock::new(PermissionManager::new(
        ToolPermissionContext {
            mode: PermissionMode::Default,
            additional_search_dirs: Vec::new(),
            additional_write_dirs: Vec::new(),
            always_allow_rules: std::collections::HashMap::new(),
            always_deny_rules: std::collections::HashMap::new(),
            always_ask_rules: std::collections::HashMap::new(),
            auto_allow_channels: std::collections::HashMap::new(),
            ask_timeout_secs: 300,
            allow_temp_scratch_writes: true,
            // Must stay false: never write rules into the real config.
            persist_grants: false,
        },
    )));
    if interactive {
        PermissionBridge {
            manager,
            gate: crate::permissions::gate::PermissionGate::new(),
            session_id: "test-session".to_string(),
            granted_dirs: GrantedSearchDirs::default(),
            granted_write_dirs: GrantedWriteDirs::default(),
            interactive: true,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            allow_skill_scripts: false,
            skill_script_dirs: None,
            auto_grant_worktree_root: false,
            worktree_root: None,
        }
    } else {
        PermissionBridge::headless(
            manager,
            GrantedSearchDirs::default(),
            GrantedWriteDirs::default(),
        )
    }
}

/// Seed a pending session-review nudge under a hermetic KERVAN_HOME and
/// return the pending file's path.
fn seed_pending_review(kervan_home: &std::path::Path) -> PathBuf {
    let dir = kervan_home.join("evolution");
    std::fs::create_dir_all(&dir).expect("evolution dir");
    let pending = dir.join("pending_review.json");
    std::fs::write(
        &pending,
        serde_json::json!({
            "session_id": "prev-session",
            "turn_count": 7,
            "user_topics": ["rust borrow checker"],
            "tools_used": ["Read"],
            "errors_count": 0,
            "skills_used": []
        })
        .to_string(),
    )
    .expect("seed pending review");
    pending
}

#[tokio::test]
async fn evolution_fragment_is_not_consumed_without_permission_bridge() {
    // Headless engines must never steal pending nudges: with no
    // permission bridge the base prompt passes through untouched.
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let pending = seed_pending_review(home.path());
    let mut config = base_config();
    config.services.evolution = Some(Arc::new(crate::engine::evolution::EvolutionEngine::new(
        &config.cwd.clone(),
    )));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(loop_config.append_system_prompt.as_deref(), Some("BASE"));
    assert!(pending.exists(), "nudge must survive a bridgeless engine");
}

#[tokio::test]
async fn evolution_fragment_is_not_consumed_by_headless_bridge() {
    // The gate is interactivity, not bridge presence: a headless bridge
    // (teams.tool_permissions inherit/bypass) resolves rules but is not a
    // human, so pending nudges stay queued for the interactive session.
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let pending = seed_pending_review(home.path());
    let mut config = base_config();
    config.services.evolution = Some(Arc::new(crate::engine::evolution::EvolutionEngine::new(
        &config.cwd.clone(),
    )));
    config.services.permission = Some(test_bridge(false));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(loop_config.append_system_prompt.as_deref(), Some("BASE"));
    assert!(pending.exists(), "headless bridge must not consume nudges");
}

#[tokio::test]
async fn evolution_fragment_is_consumed_by_interactive_bridge() {
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let pending = seed_pending_review(home.path());
    let mut config = base_config();
    config.services.evolution = Some(Arc::new(crate::engine::evolution::EvolutionEngine::new(
        &config.cwd.clone(),
    )));
    config.services.permission = Some(test_bridge(true));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    assert!(
        prompt.starts_with("BASE\n\n"),
        "unexpected prompt: {prompt}"
    );
    assert!(prompt.contains("Last Session Review"), "{prompt}");
    assert!(prompt.contains("rust borrow checker"), "{prompt}");
    assert!(!pending.exists(), "interactive engine consumes the nudge");
}

#[test]
fn engine_services_from_kit_maps_every_field() {
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.sessions_dir = Some(PathBuf::from("/tmp/kervan-sessions"));
    kit.permission = Some(test_bridge(false));
    let services = EngineServices::from_kit(&kit);
    assert!(services.telemetry.is_none());
    assert!(services.evolution.is_none());
    assert!(services.file_cache.is_none());
    assert!(services.tool_result_store.is_none());
    assert!(services.memory_store.is_none());
    let health = services.tool_health.expect("tool_health mapped");
    assert!(Arc::ptr_eq(&health, &kit.tool_health));
    assert!(services.permission.is_some());
    assert_eq!(
        services.sessions_dir,
        Some(PathBuf::from("/tmp/kervan-sessions"))
    );
}

#[tokio::test]
async fn locality_and_caller_node_urn_propagate_from_engine_services() {
    let mut config = base_config();
    let remote = crate::tools::trait_def::ExecutionLocality::Remote {
        node_urn: "urn:kervan:node:worker-42".to_string(),
        node_alias: "worker-42".to_string(),
        owner_pubkey_hex: "cafe01".to_string(),
    };
    config.services.locality = remote.clone();
    config.services.caller_node_urn = Some("urn:kervan:node:caller-9".to_string());
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(loop_config.locality, remote);
    assert_eq!(
        loop_config.caller_node_urn.as_deref(),
        Some("urn:kervan:node:caller-9")
    );
}

#[tokio::test]
async fn initial_budget_passes_through_both_ways() {
    let engine = QueryEngine::new(base_config());
    let with = QueryLoopConfig::from_engine(
        &engine,
        PerQueryParams {
            initial_budget: Some((BudgetStatus::Normal, 42)),
        },
    )
    .await;
    assert_eq!(with.initial_budget, Some((BudgetStatus::Normal, 42)));
    let without = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(without.initial_budget, None);
}

#[tokio::test]
async fn tool_health_reuses_configured_tracker_else_fresh_per_query() {
    let tracker = Arc::new(crate::engine::tool_health::ToolHealthTracker::new());
    let mut config = base_config();
    config.services.tool_health = Some(Arc::clone(&tracker));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert!(Arc::ptr_eq(&loop_config.tool_health, &tracker));

    let engine = QueryEngine::new(base_config());
    let first = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let second = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert!(!Arc::ptr_eq(&first.tool_health, &second.tool_health));
}

#[tokio::test]
async fn injected_instructions_loader_supplies_the_cached_instructions() {
    // #1098 regression: an injected loader (not the production one) feeds
    // the cached project instructions, so construction never reads the
    // real state-root global layer.
    let mut config = base_config();
    config.services.project_instructions_loader =
        Some(Arc::new(|_| Some("INJECTED_INSTRUCTIONS_1098".to_string())));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(
        loop_config.project_instructions.as_deref(),
        Some("INJECTED_INSTRUCTIONS_1098")
    );
}

#[tokio::test]
async fn refresh_context_cache_uses_the_injected_instructions_loader() {
    // #1098 regression: refresh must go through the injected loader too,
    // not the production load_project_instructions (no state-root layer).
    // The loader returns a distinct sentinel per call: construction takes
    // the first, refresh_context_cache must take the second.
    // Hermetic pin (#1143): hold HomeEnv so a parallel test flipping
    // KERVAN_HOME cannot change the stat signature's user candidate
    // mid-test and trigger an extra per-turn reload.
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let mut config = base_config();
    config.services.project_instructions_loader = Some(Arc::new(move |_| {
        let n = loader_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(if n == 0 {
            "CONSTRUCTION_1098".to_string()
        } else {
            "REFRESHED_1098".to_string()
        })
    }));
    let mut engine = QueryEngine::new(config);
    engine.refresh_context_cache();
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(
        loop_config.project_instructions.as_deref(),
        Some("REFRESHED_1098")
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn instructions_reload_mid_session_when_file_changes() {
    // #1143 regression: an AGENTS.md edit mid-engine-life must land on the
    // next per-turn config build, through the real loader seam.
    let dir = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let agents = dir.path().join("AGENTS.md");
    std::fs::write(&agents, "VERSION_ONE_RULES").expect("seed v1");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loader_calls = Arc::clone(&calls);
    let mut config = base_config();
    config.cwd = dir.path().to_path_buf();
    config.services.project_instructions_loader = Some(Arc::new(move |cwd| {
        loader_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        crate::engine::api_builder::load_project_instructions_with_caps_in(
            cwd,
            None,
            crate::config::project_instructions_max_file_bytes(),
            crate::config::project_instructions_max_total_bytes(),
        )
    }));
    let engine = QueryEngine::new(config);

    let first = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let text = first.project_instructions.expect("v1 instructions");
    assert!(text.contains("VERSION_ONE_RULES"), "{text}");

    // Unchanged files: stat-unchanged fast path — no re-read.
    let second = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(second.project_instructions.as_deref(), Some(text.as_str()));
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "unchanged signature must not re-invoke the loader"
    );

    // Mid-session edit (different size): next turn picks it up.
    std::fs::write(&agents, "VERSION_TWO_RULES_WITH_MORE_TEXT").expect("edit v2");
    let third = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let text = third.project_instructions.expect("v2 instructions");
    assert!(text.contains("VERSION_TWO_RULES_WITH_MORE_TEXT"), "{text}");
    assert!(!text.contains("VERSION_ONE_RULES"), "{text}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn instructions_clear_when_file_deleted_mid_session() {
    // #1143: deleting the last candidate file drops the cached block on
    // the next turn instead of serving the stale text forever.
    let dir = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("tempdir");
    let _env = HomeEnv::new(Some(home.path()), Some(home.path()));
    let agents = dir.path().join("AGENTS.md");
    std::fs::write(&agents, "ONLY_VERSION").expect("seed");
    let mut config = base_config();
    config.cwd = dir.path().to_path_buf();
    let engine = QueryEngine::new(config);
    let first = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert!(
        first
            .project_instructions
            .as_deref()
            .is_some_and(|t| t.contains("ONLY_VERSION")),
        "{:?}",
        first.project_instructions
    );

    std::fs::remove_file(&agents).expect("delete");
    let second = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(second.project_instructions, None);
}

fn seed_memory_file(dir: &std::path::Path) -> std::path::PathBuf {
    use crate::engine::memory::MemoryEntry;
    let path = dir.join("memory.jsonl");
    let mk = |id: &str, content: &str, importance: f64| MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category: MemoryCategory::Fact,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        ..Default::default()
    };
    let mut entries: Vec<MemoryEntry> = (0..3)
        .map(|i| {
            mk(
                &format!("filler{i}"),
                &format!(
                    "filler record {i} {}",
                    "alpha beta gamma delta epsilon zeta ".repeat(3)
                ),
                0.9,
            )
        })
        .collect();
    entries.push(mk(
        "pg-target",
        "Postgres port is 5433 on the staging cluster",
        0.3,
    ));
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{body}\n")).expect("seed memory file");
    path
}

fn user_engine_message(text: &str) -> crate::models::message::Message {
    use crate::models::message::{ApiUserMessage, Message, MessageContent};
    Message {
        uuid: "u1".to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

#[tokio::test]
async fn prompt_build_with_boost_off_leaves_memory_file_byte_identical() {
    // #1363 opt-out: all three flags off — building prompts across
    // turns writes nothing and boosts nothing.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = seed_memory_file(dir.path());
    let store = Arc::new(MemoryStore::load_with_path(path.clone()));
    store.set_decay_config(crate::engine::memory::DecayConfig {
        prompt_recall_boost: false,
        relevant_prefetch: false,
        endpoint_repeat: false,
        ..crate::engine::memory::DecayConfig::default()
    });
    let mut config = base_config();
    config.services.memory_store = Some(Arc::clone(&store));
    let mut engine = QueryEngine::new(config);
    engine.set_messages(vec![user_engine_message("postgres port")]);
    let before = std::fs::read(&path).expect("seeded file");
    for _ in 0..3 {
        let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
        let prompt = loop_config.append_system_prompt.expect("prompt");
        assert!(prompt.contains("filler record 0"), "{prompt}");
        assert!(!prompt.contains("## Relevant memory"), "{prompt}");
    }
    assert_eq!(
        std::fs::read(&path).expect("memory file"),
        before,
        "boost off must leave memory.jsonl byte-identical"
    );
    for e in store.list().await {
        assert_eq!(e.recall_count, 0);
    }
}

#[tokio::test]
async fn prompt_recall_boost_reinforces_shown_entries_within_one_coalesced_rewrite() {
    // #1363 Phase A: boost on reinforces shown entries; repeated turns
    // inside the coalesce window cause no immediate rewrites and at
    // most one trailing rewrite (the #517/#545 debounce, reused).
    let dir = tempfile::tempdir().expect("tempdir");
    let path = seed_memory_file(dir.path());
    let store = Arc::new(MemoryStore::load_with_path(path.clone()));
    store.set_decay_config(crate::engine::memory::DecayConfig {
        prompt_recall_boost: true,
        ..crate::engine::memory::DecayConfig::default()
    });
    let mut config = base_config();
    config.services.memory_store = Some(Arc::clone(&store));
    let engine = QueryEngine::new(config);

    // Turn 1: leading-edge write lands immediately.
    let _ = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let after_first = std::fs::read(&path).expect("memory file");
    let persisted: Vec<_> = MemoryStore::load_with_path(path.clone())
        .list()
        .await
        .into_iter()
        .filter(|e| e.id.starts_with("filler"))
        .collect();
    assert!(
        persisted
            .iter()
            .all(|e| e.recall_count == 1 && e.last_recalled_at.is_some()),
        "turn 1 must reinforce shown entries: {persisted:?}"
    );

    // Turns 2 and 3 inside the window: boosted in memory, but the file
    // is untouched — the rewrites coalesce into one trailing write.
    let _ = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let _ = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    assert_eq!(
        std::fs::read(&path).expect("memory file"),
        after_first,
        "in-window turns must not rewrite memory.jsonl"
    );

    // The single trailing write persists the final boost of the burst.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let reloaded = MemoryStore::load_with_path(path.clone()).list().await;
        let fillers: Vec<_> = reloaded
            .iter()
            .filter(|e| e.id.starts_with("filler"))
            .collect();
        if fillers.iter().all(|e| e.recall_count == 3) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "trailing write never persisted the burst: {fillers:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn relevant_prefetch_renders_before_fragment_only_for_matching_query() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = seed_memory_file(dir.path());
    let store = Arc::new(MemoryStore::load_with_path(path));
    store.set_decay_config(crate::engine::memory::DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        ..crate::engine::memory::DecayConfig::default()
    });
    let mut config = base_config();
    config.services.memory_store = Some(Arc::clone(&store));
    let mut engine = QueryEngine::new(config);
    engine.set_messages(vec![user_engine_message("postgres port")]);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    let prefetch_at = prompt.find("## Relevant memory").expect("prefetch block");
    let fragment_at = prompt.find("# Long-term Memory").expect("fragment");
    assert!(
        prefetch_at < fragment_at,
        "prefetch directly before fragment: {prompt}"
    );
    assert!(prompt.contains("Postgres port is 5433"), "{prompt}");
    assert_eq!(
        prompt.matches("Postgres port is 5433").count(),
        1,
        "no double-render across blocks: {prompt}"
    );

    // Non-matching query: no block at all.
    let mut engine = QueryEngine::new({
        let mut c = base_config();
        c.services.memory_store = Some(Arc::clone(&store));
        c
    });
    engine.set_messages(vec![user_engine_message("kubernetes ingress tls")]);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    assert!(!prompt.contains("## Relevant memory"), "{prompt}");
}

#[tokio::test]
async fn kit_built_engine_inherits_prompt_memory_behaviour() {
    // #1363: team sub-agent engines built from the kit reach the same
    // `from_engine` seam — boost and prefetch apply with no separate
    // code path.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = seed_memory_file(dir.path());
    let store = Arc::new(MemoryStore::load_with_path(path));
    store.set_decay_config(crate::engine::memory::DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        prompt_recall_boost: true,
        ..crate::engine::memory::DecayConfig::default()
    });
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.memory_store = Some(Arc::clone(&store));
    let services = EngineServices::from_kit(&kit);
    assert!(
        services
            .memory_store
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &store)),
        "kit memory store must flow into engine services"
    );
    let mut config = base_config();
    config.services = services;
    let mut engine = QueryEngine::new(config);
    engine.set_messages(vec![user_engine_message("postgres port")]);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    assert!(prompt.contains("## Relevant memory"), "{prompt}");
    assert!(prompt.contains("Postgres port is 5433"), "{prompt}");
    let target = store
        .list()
        .await
        .into_iter()
        .find(|e| e.id == "pg-target")
        .expect("target entry");
    assert_eq!(
        target.recall_count, 1,
        "prefetch-shown entry is prompt-shown and reinforced"
    );
}

#[tokio::test]
async fn kit_built_engine_sees_merged_global_and_project_fragment() {
    // #1367 acceptance: a kit-built engine (team sub-agent shape) whose
    // cwd has a project `.kervan/` sees the same merged global+project
    // fragment as the parent interactive engine bound via `store_for`;
    // a cwd without `.kervan/` folds to the global store unchanged.
    use crate::engine::memory::MemoryEntry;
    fn seed_entry(path: &std::path::Path, id: &str, content: &str) {
        let entry = MemoryEntry {
            id: id.to_string(),
            content: content.to_string(),
            category: MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "test".to_string(),
            importance: 0.9,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            ..Default::default()
        };
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string(&entry).unwrap()),
        )
        .expect("seed memory file");
    }
    fn hermetic_services() -> EngineServices {
        let mut services = EngineServices::default();
        services.project_instructions_loader =
            base_config().services.project_instructions_loader.clone();
        services
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let global_path = dir.path().join("global.jsonl");
    seed_entry(&global_path, "g1", "global only fact about tea");
    let global_store = Arc::new(MemoryStore::load_with_path(global_path.clone()));
    let registry = Arc::new(
        crate::engine::memory::MemoryStoreRegistry::with_default_path(
            Arc::clone(&global_store),
            global_path,
        ),
    );

    let project_cwd = dir.path().join("project");
    std::fs::create_dir_all(project_cwd.join(".kervan")).expect("project .kervan");
    seed_entry(
        &project_cwd.join(".kervan").join("memory.jsonl"),
        "p1",
        "project only fact about this repo",
    );

    // Kit-built engine: registry flows through `from_kit`.
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.memory_store = Some(Arc::clone(&global_store));
    kit.memory_stores = Some(Arc::clone(&registry));
    let mut kit_services = EngineServices::from_kit(&kit);
    kit_services.project_instructions_loader = hermetic_services().project_instructions_loader;
    assert!(
        kit_services
            .memory_stores
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, &registry)),
        "kit memory registry must flow into engine services"
    );
    let mut kit_config = base_config();
    kit_config.cwd = project_cwd.clone();
    kit_config.services = kit_services;
    let kit_engine = QueryEngine::new(kit_config);
    let kit_prompt = QueryLoopConfig::from_engine(&kit_engine, no_budget())
        .await
        .append_system_prompt
        .expect("kit prompt");
    assert!(
        kit_prompt.contains("global only fact about tea"),
        "{kit_prompt}"
    );
    let project_at = kit_prompt
        .find("## Project memory")
        .expect("project section");
    assert!(
        kit_prompt[project_at..].contains("project only fact about this repo"),
        "{kit_prompt}"
    );

    // Interactive engine bound to the session store: identical prompt.
    let mut interactive_services = hermetic_services();
    interactive_services.memory_store = Some(registry.store_for(&project_cwd));
    interactive_services.memory_stores = Some(Arc::clone(&registry));
    let mut interactive_config = base_config();
    interactive_config.cwd = project_cwd.clone();
    interactive_config.services = interactive_services;
    let interactive_engine = QueryEngine::new(interactive_config);
    let interactive_prompt = QueryLoopConfig::from_engine(&interactive_engine, no_budget())
        .await
        .append_system_prompt
        .expect("interactive prompt");
    assert_eq!(kit_prompt, interactive_prompt);

    // Cwd without `.kervan/`: global only, no project section.
    let bare_cwd = dir.path().join("bare");
    std::fs::create_dir_all(&bare_cwd).expect("bare cwd");
    let mut bare_services = hermetic_services();
    bare_services.memory_store = Some(Arc::clone(&global_store));
    bare_services.memory_stores = Some(Arc::clone(&registry));
    let mut bare_config = base_config();
    bare_config.cwd = bare_cwd;
    bare_config.services = bare_services;
    let bare_engine = QueryEngine::new(bare_config);
    let bare_prompt = QueryLoopConfig::from_engine(&bare_engine, no_budget())
        .await
        .append_system_prompt
        .expect("bare prompt");
    assert!(
        bare_prompt.contains("global only fact about tea"),
        "{bare_prompt}"
    );
    assert!(
        !bare_prompt.contains("## Project memory"),
        "registry folding must stay global-only: {bare_prompt}"
    );
    assert!(
        !bare_prompt.contains("project only fact about this repo"),
        "{bare_prompt}"
    );
}

#[tokio::test]
async fn spawn_override_engine_sees_parent_fragment_under_operator_config() {
    // #1367 acceptance, team shape: a spawn-time override store from
    // `load_for_project` carries `DecayConfig::default()` (never
    // registry-stamped), while the parent interactive store carries
    // the operator config. Under `temporal_enabled=true` the kit
    // engine must still hide the superseded project entry exactly
    // like the parent — the merged project section derives its
    // config from the global store, not from the override instance.
    use crate::engine::memory::MemoryEntry;
    fn seed_entries(path: &std::path::Path, entries: &[MemoryEntry]) {
        let body = entries
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(path, format!("{body}\n")).expect("seed memory file");
    }
    fn base_entry(id: &str, content: &str) -> MemoryEntry {
        MemoryEntry {
            id: id.to_string(),
            content: content.to_string(),
            category: MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "test".to_string(),
            importance: 0.9,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            ..Default::default()
        }
    }
    fn hermetic_services() -> EngineServices {
        let mut services = EngineServices::default();
        services.project_instructions_loader =
            base_config().services.project_instructions_loader.clone();
        services
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let global_path = dir.path().join("global.jsonl");
    seed_entries(
        &global_path,
        &[base_entry("g1", "global only fact about tea")],
    );
    let global_store = Arc::new(MemoryStore::load_with_path(global_path.clone()));
    let registry = Arc::new(
        crate::engine::memory::MemoryStoreRegistry::with_default_path(
            Arc::clone(&global_store),
            global_path,
        ),
    );
    registry.set_decay_config_all(crate::engine::memory::DecayConfig {
        temporal_enabled: true,
        prompt_char_budget: 4242,
        ..crate::engine::memory::DecayConfig::default()
    });

    let project_cwd = dir.path().join("project");
    std::fs::create_dir_all(project_cwd.join(".kervan")).expect("project .kervan");
    let mut superseded = base_entry("p-old", "project superseded stale fact");
    superseded.valid_until = Some("2000-01-01T00:00:00+00:00".to_string());
    superseded.superseded_by = Some("p1".to_string());
    seed_entries(
        &project_cwd.join(".kervan").join("memory.jsonl"),
        &[
            base_entry("p1", "project active fact about widgets"),
            superseded,
        ],
    );

    // Interactive parent: registry store, stamped with operator config.
    let mut interactive_services = hermetic_services();
    interactive_services.memory_store = Some(registry.store_for(&project_cwd));
    interactive_services.memory_stores = Some(Arc::clone(&registry));
    let mut interactive_config = base_config();
    interactive_config.cwd = project_cwd.clone();
    interactive_config.services = interactive_services;
    let interactive_engine = QueryEngine::new(interactive_config);
    let interactive_prompt = QueryLoopConfig::from_engine(&interactive_engine, no_budget())
        .await
        .append_system_prompt
        .expect("interactive prompt");
    assert!(
        !interactive_prompt.contains("project superseded stale fact"),
        "parent must hide the superseded entry: {interactive_prompt}"
    );

    // Kit engine with the real spawn-override shape: a fresh
    // `load_for_project` instance over the same project file.
    let override_store = Arc::new(MemoryStore::load_for_project(&project_cwd));
    assert_ne!(
        override_store.decay_config(),
        registry.store_for(&project_cwd).decay_config(),
        "precondition: the override carries the default config, not the operator one"
    );
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    kit.memory_store = Some(Arc::clone(&override_store));
    kit.memory_stores = Some(Arc::clone(&registry));
    let mut kit_services = EngineServices::from_kit(&kit);
    kit_services.project_instructions_loader = hermetic_services().project_instructions_loader;
    let mut kit_config = base_config();
    kit_config.cwd = project_cwd.clone();
    kit_config.services = kit_services;
    let kit_engine = QueryEngine::new(kit_config);
    let kit_prompt = QueryLoopConfig::from_engine(&kit_engine, no_budget())
        .await
        .append_system_prompt
        .expect("kit prompt");
    assert!(
        kit_prompt.contains("project active fact about widgets"),
        "{kit_prompt}"
    );
    assert!(
        !kit_prompt.contains("project superseded stale fact"),
        "spawn-override engine must hide the superseded entry like its parent: {kit_prompt}"
    );
    assert_eq!(
        kit_prompt, interactive_prompt,
        "kit-built engine must see the same merged fragment as the parent"
    );
}

#[tokio::test]
async fn merged_prompt_recall_boost_reinforces_both_stores() {
    // Merged mode (#1367) with `prompt_recall_boost` on: shown global
    // and project entries are each reinforced on the store holding
    // them, through the real `from_engine` seam. The project source
    // is a spawn-override `load_for_project` instance (default
    // config, `recall_boost` 0.1): the boost must still apply the
    // operator `recall_boost` (0.3), not the override's default.
    use crate::engine::memory::MemoryEntry;
    fn seed_entry(path: &std::path::Path, id: &str, content: &str) {
        let entry = MemoryEntry {
            id: id.to_string(),
            content: content.to_string(),
            category: MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "test".to_string(),
            importance: 0.5,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            ..Default::default()
        };
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string(&entry).unwrap()),
        )
        .expect("seed memory file");
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let global_path = dir.path().join("global.jsonl");
    seed_entry(&global_path, "g1", "global only fact about tea");
    let global_store = Arc::new(MemoryStore::load_with_path(global_path.clone()));
    let registry = Arc::new(
        crate::engine::memory::MemoryStoreRegistry::with_default_path(
            Arc::clone(&global_store),
            global_path,
        ),
    );
    registry.set_decay_config_all(crate::engine::memory::DecayConfig {
        prompt_recall_boost: true,
        recall_boost: 0.3,
        ..crate::engine::memory::DecayConfig::default()
    });

    let project_cwd = dir.path().join("project");
    std::fs::create_dir_all(project_cwd.join(".kervan")).expect("project .kervan");
    seed_entry(
        &project_cwd.join(".kervan").join("memory.jsonl"),
        "p1",
        "project only fact about this repo",
    );

    let project_override = Arc::new(MemoryStore::load_for_project(&project_cwd));
    let mut services = EngineServices::default();
    services.project_instructions_loader =
        base_config().services.project_instructions_loader.clone();
    services.memory_store = Some(Arc::clone(&project_override));
    services.memory_stores = Some(Arc::clone(&registry));
    let mut config = base_config();
    config.cwd = project_cwd.clone();
    config.services = services;
    let engine = QueryEngine::new(config);
    let prompt = QueryLoopConfig::from_engine(&engine, no_budget())
        .await
        .append_system_prompt
        .expect("prompt");
    assert!(prompt.contains("global only fact about tea"), "{prompt}");
    assert!(
        prompt.contains("project only fact about this repo"),
        "{prompt}"
    );

    let global_entry = global_store
        .list()
        .await
        .into_iter()
        .find(|e| e.id == "g1")
        .expect("global entry");
    assert_eq!(
        global_entry.recall_count, 1,
        "merged boost must reinforce the global entry on the global store"
    );
    let project_entry = project_override
        .list()
        .await
        .into_iter()
        .find(|e| e.id == "p1")
        .expect("project entry");
    assert_eq!(
        project_entry.recall_count, 1,
        "merged boost must reinforce the project entry on the project store"
    );
    assert!(
        (project_entry.importance - 0.8).abs() < 1e-9,
        "project boost must use the operator recall_boost (0.5 + 0.3), got {}",
        project_entry.importance
    );
}

#[tokio::test]
async fn prompt_recall_boost_on_degraded_store_writes_nothing() {
    // #1363 Phase A on a degraded store, through the real `from_engine`
    // seam: the boost is dropped under the persist lock, so the
    // operator's file stays byte-identical and no entry keeps a
    // ranking it would lose at the next load.
    use crate::engine::memory::MemoryEntry;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // EISDIR seam: a directory at the memory path degrades the load.
    std::fs::create_dir_all(&path).expect("dir at memory path");
    let store = Arc::new(MemoryStore::load_with_path(path.clone()));
    assert!(
        store.degraded_reason().await.is_some(),
        "the injected read failure must degrade the store"
    );
    std::fs::remove_dir(&path).unwrap();
    let seeded_path = seed_memory_file(dir.path());
    assert_eq!(seeded_path, path);
    let before = std::fs::read(&path).expect("seeded file");
    // The degraded blind snapshot carries an entry in memory.
    store
        .seed_for_tests(MemoryEntry {
            id: "filler0".to_string(),
            content:
                "filler record 0 alpha beta gamma delta epsilon zeta alpha beta gamma delta epsilon zeta alpha beta gamma delta epsilon zeta "
                    .to_string(),
            category: MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "test".to_string(),
            importance: 0.9,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            ..Default::default()
        })
        .await;
    store.set_decay_config(crate::engine::memory::DecayConfig {
        prompt_recall_boost: true,
        ..crate::engine::memory::DecayConfig::default()
    });
    let mut config = base_config();
    config.services.memory_store = Some(Arc::clone(&store));
    let engine = QueryEngine::new(config);
    let loop_config = QueryLoopConfig::from_engine(&engine, no_budget()).await;
    let prompt = loop_config.append_system_prompt.expect("prompt");
    assert!(prompt.contains("filler record 0"), "{prompt}");
    assert_eq!(
        std::fs::read(&path).expect("memory file"),
        before,
        "degraded store must drop the prompt-recall boost without writing"
    );
    for e in store.list().await {
        assert_eq!(e.recall_count, 0, "no boost reaches a degraded snapshot");
    }
}
