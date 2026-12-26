use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::config::{modify_config_file, reload_config_from_path_with_cwd};
use kervan_core::engine::api_builder::build_dynamic_reminder;
use kervan_core::engine::cross_session_db::{CrossSessionDb, SessionIndex};
use kervan_core::engine::git_info::GitInfo;
use kervan_core::engine::memory::store::MemoryError;
use kervan_core::engine::memory::{MemoryArchive, MemoryCategory, MemoryStore};
use kervan_core::engine::query_engine::{
    AdaptiveCompactTracker, MicroCompactConfig, QueryLoopConfig, ThinkingConfig,
};
use kervan_core::engine::token_counter::TokenCounter;
use kervan_core::engine::tool_health::ToolHealthTracker;
use kervan_core::ipc::lifecycle::resolve_model_precedence;
use kervan_core::mesh::ExtractionGuard;
use kervan_core::permissions::manager::{
    PermissionManager, PermissionResult, ToolPermissionContext,
};
use kervan_core::tools::builtins::backup::backup_file_before_write;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::watch;

fn make_test_config() -> QueryLoopConfig {
    let (_abort_tx, abort_rx) = watch::channel(false);
    QueryLoopConfig {
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            api_path: None,
        })),
        expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        tools: vec![],
        model: "test-model".to_string(),
        max_turns: None,
        cwd: PathBuf::from("/tmp"),
        custom_system_prompt: None,
        append_system_prompt: None,
        project_instructions: None,
        git_info: None,
        thinking_config: ThinkingConfig::Disabled,
        abort_rx,
        session_id: None,
        fallback_models: vec![],
        max_retries_per_model: 2,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        token_counter: Arc::new(tokio::sync::Mutex::new(TokenCounter::new(200_000, 0.7))),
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
        adaptive_compact: AdaptiveCompactTracker::new(),
        tool_health: Arc::new(ToolHealthTracker::new()),
        permission: None,
        max_budget_usd: None,
        max_tokens_budget: None,
        max_tokens: 16_384,
        micro_compact: MicroCompactConfig::default(),
        telemetry: None,
        evolution: None,
        sessions_dir: None,
        api_timeout_secs: 300,
        locality: kervan_core::tools::trait_def::ExecutionLocality::Local,
        caller_node_urn: None,
    }
}

#[test]
fn test_model_precedence_resolution() {
    // 1. Client initialize model overrides env and config default (#502)
    let m1 = resolve_model_precedence(
        Some("claude-3-opus-20240229".to_string()),
        Some("claude-3-5-sonnet-20241022".to_string()),
        "claude-3-5-haiku-20241022",
    );
    assert_eq!(m1, "claude-3-opus-20240229");

    // 2. Env variable ANTHROPIC_MODEL overrides config default (#502)
    let m2 = resolve_model_precedence(
        None,
        Some("claude-3-5-sonnet-20241022".to_string()),
        "claude-3-5-haiku-20241022",
    );
    assert_eq!(m2, "claude-3-5-sonnet-20241022");

    // 3. Config default used when neither client nor env specifies a model (#502)
    let m3 = resolve_model_precedence(None, None, "claude-3-5-haiku-20241022");
    assert_eq!(m3, "claude-3-5-haiku-20241022");
}

#[test]
fn test_bounded_git_reminder() {
    let mut config = make_test_config();
    let mut files = Vec::new();
    for i in 0..120 {
        files.push(format!("file_{i}.txt"));
    }
    config.git_info = Some(GitInfo {
        branch: Some("main".to_string()),
        has_changes: true,
        staged_files: files.clone(),
        modified_files: Vec::new(),
        untracked_files: files,
    });

    let reminder = build_dynamic_reminder(&config, config.recent_messages_for_rules.len())
        .expect("reminder should be generated");
    assert!(reminder.contains("Staged:"));
    assert!(reminder.contains("(... and 70 more files)"));
    assert!(reminder.contains("Untracked:"));
}

#[test]
fn test_cross_session_neighbor_isolation_and_delete() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cross_session_test.db");
    let db = CrossSessionDb::with_path(&db_path).unwrap();

    // Session 1
    db.index_session(SessionIndex {
        id: "sess-1".to_string(),
        cwd: "/tmp/proj1".to_string(),
        model: "model-1".to_string(),
        started_at: "2026-09-09T10:00:00Z".to_string(),
        ended_at: "2026-09-09T10:05:00Z".to_string(),
        turn_count: 2,
        cost_usd: 0.01,
    })
    .unwrap();
    db.index_message(
        "sess-1",
        "user",
        "session 1 private message",
        "2026-09-09T10:01:00Z",
    )
    .unwrap();

    // Session 2
    db.index_session(SessionIndex {
        id: "sess-2".to_string(),
        cwd: "/tmp/proj2".to_string(),
        model: "model-2".to_string(),
        started_at: "2026-09-09T10:10:00Z".to_string(),
        ended_at: "2026-09-09T10:15:00Z".to_string(),
        turn_count: 2,
        cost_usd: 0.01,
    })
    .unwrap();
    db.index_message(
        "sess-2",
        "user",
        "session 2 target message",
        "2026-09-09T10:11:00Z",
    )
    .unwrap();

    // Search session 2: neighbor context MUST NOT leak session 1 message (#513)
    let results = db.search_with_context("target", 5);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].session_id, "sess-2");
    assert!(
        !results[0].snippet.contains("session 1 private message"),
        "neighbor context leaked cross-session message: {}",
        results[0].snippet
    );

    // Delete session 2 (#513)
    db.delete_session("sess-2").unwrap();
    let after_delete = db.search("target", 5);
    assert!(
        after_delete.is_empty(),
        "deleted session messages must be purged from FTS index"
    );
}

#[tokio::test]
async fn test_memory_short_prefix_delete_and_archive_rejected() {
    let dir = tempdir().unwrap();
    let store_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("archive.jsonl");
    let store = MemoryStore::load_with_path(store_path);
    let archive = MemoryArchive::load_with_path(archive_path.clone());

    let e = store
        .add(
            "Secret token 1234".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();

    // Prefix < 8 characters must be rejected for delete (#517)
    let del_err = store.delete("sec").await;
    assert!(del_err.is_err(), "delete with <8 char prefix must fail");

    // Prefix < 8 characters must be rejected for archive_by_id (#517) — as an
    // invalid id, not as "not found" (they are different answers, #667 review).
    let arch_res = store.archive_by_id("sec", &archive).await;
    assert!(
        matches!(arch_res, Err(MemoryError::InvalidId(_))),
        "archive_by_id with <8 char prefix must return InvalidId, got {arch_res:?}"
    );

    // Valid 8-char prefix succeeds
    let prefix = &e.entry.id[..8];
    let del_ok = store.delete(prefix).await.unwrap();
    assert!(del_ok, "exact 8-character prefix delete must succeed");

    // Archive file permissions (#517)
    archive
        .archive_memory(e.entry)
        .await
        .expect("archive write");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&archive_path).unwrap();
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o600,
            "archive file must have 0600 mode"
        );
    }
}

#[tokio::test]
async fn test_permission_command_glob_matching_and_category_validation() {
    let manager = PermissionManager::new(ToolPermissionContext::default());

    // Category validation: unknown category must be rejected with error (#523)
    let bad_cat = manager.add_rule("invalid_cat", "config", "Bash", Some("rm *".to_string()));
    assert!(
        bad_cat.is_err(),
        "unknown permission category must return Err"
    );

    // Add valid deny rule for Bash with pattern "rm -rf *" (#523)
    manager
        .add_rule("deny", "config", "Bash", Some("rm -rf *".to_string()))
        .unwrap();

    // When tool input is passed as serialized JSON {"command": "rm -rf /tmp/danger"},
    // it must match the pattern (#523)
    let input_json = serde_json::json!({
        "command": "rm -rf /tmp/danger"
    })
    .to_string();

    let result = manager.check_permission("Bash", Some(&input_json));
    assert!(
        matches!(result, PermissionResult::Deny { .. }),
        "deny rule 'rm -rf *' must match JSON command input, got: {:?}",
        result
    );
}

#[tokio::test]
async fn test_backup_uniqueness_same_second() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("source.txt");
    std::fs::write(&file, "version 1").unwrap();

    // First backup
    backup_file_before_write(&file, dir.path()).await.unwrap();

    // Immediately overwrite and backup again within the same second (#523)
    std::fs::write(&file, "version 2").unwrap();
    backup_file_before_write(&file, dir.path()).await.unwrap();

    let backup_dir = dir.path().join(".kervan").join("backups");
    let entries: Vec<_> = std::fs::read_dir(&backup_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();

    assert_eq!(
        entries.len(),
        2,
        "consecutive same-second edits must produce 2 distinct backups without clobbering"
    );
}

#[test]
fn test_config_modify_atomicity_and_workspace_override_reload() {
    let dir = tempdir().unwrap();
    let global_cfg_path = dir.path().join("config.json");

    // Initial save
    let (saved_cfg, ()) = modify_config_file(&global_cfg_path, |cfg| {
        cfg.max_turns = Some(10);
        cfg.primary_profile = None;
        cfg.model_profiles.clear();
        cfg.model = "initial-model".to_string();
        Ok(())
    })
    .unwrap();
    assert_eq!(saved_cfg.model, "initial-model");
    assert_eq!(saved_cfg.max_turns, Some(10));

    // Concurrent/subsequent modification
    let (updated_cfg, ()) = modify_config_file(&global_cfg_path, |cfg| {
        cfg.max_turns = Some(25);
        if let Some(p) = cfg
            .primary_profile
            .as_ref()
            .and_then(|name| cfg.model_profiles.get_mut(name))
        {
            p.model = "updated-model".to_string();
        }
        cfg.model = "updated-model".to_string();
        Ok(())
    })
    .unwrap();
    assert_eq!(updated_cfg.model, "updated-model");
    assert_eq!(updated_cfg.max_turns, Some(25));

    // Real workspace config fixture (Tier 3) so the reload actually exercises
    // override preservation rather than a no-op (#545).
    let workspace_dir = dir.path().join("workspace");
    std::fs::create_dir_all(workspace_dir.join(".kervan")).unwrap();
    std::fs::write(
        workspace_dir.join(".kervan").join("config.json"),
        r#"{"model":"workspace-model","max_turns":7,"teams":{"max_subagents_per_team":3}}"#,
    )
    .unwrap();

    // Env vars would otherwise outrank the workspace fixture; clear + restore.
    let original_model = std::env::var("KERVAN_MODEL").ok();
    let original_turns = std::env::var("KERVAN_MAX_TURNS").ok();
    std::env::remove_var("KERVAN_MODEL");
    std::env::remove_var("KERVAN_MAX_TURNS");

    // Reload preserving workspace overrides (#524): project wins over disk.
    let mut current = updated_cfg.clone();
    let outcome =
        reload_config_from_path_with_cwd(&mut current, &global_cfg_path, Some(&workspace_dir))
            .unwrap();
    assert_eq!(current.model, "workspace-model");
    assert_eq!(current.max_turns, Some(7));
    // Env-immune key proves the workspace fixture was actually applied.
    assert_eq!(current.teams.max_subagents_per_team, 3);
    assert!(outcome.non_reloadable_ignored.is_empty());

    match original_model {
        Some(v) => std::env::set_var("KERVAN_MODEL", v),
        None => std::env::remove_var("KERVAN_MODEL"),
    }
    match original_turns {
        Some(v) => std::env::set_var("KERVAN_MAX_TURNS", v),
        None => std::env::remove_var("KERVAN_MAX_TURNS"),
    }
}

#[test]
fn test_export_path_containment_rejection() {
    let dir = tempdir().unwrap();
    let work_cwd = dir.path().join("workspace");
    std::fs::create_dir_all(&work_cwd).unwrap();

    // Traversal outside work_cwd must be rejected (#525)
    let escape_target = PathBuf::from("../../etc/passwd");
    let escape_res = ExtractionGuard::assert_worktree_containment(&work_cwd, &escape_target);
    assert!(
        escape_res.is_err(),
        "path traversal escape must be rejected"
    );

    // Absolute daemon target outside work_cwd must be rejected (#525)
    let abs_escape = PathBuf::from("/etc/passwd");
    let abs_res = ExtractionGuard::assert_worktree_containment(&work_cwd, &abs_escape);
    assert!(
        abs_res.is_err(),
        "absolute path outside worktree must be rejected"
    );

    // Contained path must succeed
    let valid_target = PathBuf::from("exports/transcript.md");
    let valid_res = ExtractionGuard::assert_worktree_containment(&work_cwd, &valid_target);
    assert!(
        valid_res.is_ok(),
        "contained path inside worktree must succeed"
    );
}
