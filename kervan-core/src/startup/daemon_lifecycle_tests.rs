//! daemon_lifecycle_tests (split from startup.rs).
use super::*;

#[test]
fn accept_backoff_escalates_then_caps() {
    assert_eq!(accept_backoff_ms(1), 10);
    assert_eq!(accept_backoff_ms(2), 20);
    assert_eq!(accept_backoff_ms(3), 40);
    assert_eq!(accept_backoff_ms(10), ACCEPT_MAX_BACKOFF_MS);
    assert_eq!(accept_backoff_ms(u32::MAX), ACCEPT_MAX_BACKOFF_MS);
}

#[test]
fn seeding_knob_off_seeds_nothing_beyond_home_and_config() {
    let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    // HOME unset → brand::home_opt() is None → no home root is seeded,
    // and with the scratch knob off specifically no temp root (#572:
    // no invented fallback; #1082: the knob restores the old boundary).
    seed_granted_dirs_in(None, Path::new("/tmp"), false, &search, &write, &[], &[]);
    assert!(search.read().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert!(write.read().unwrap_or_else(|e| e.into_inner()).is_empty());
}

#[test]
fn seeding_knob_on_grants_temp_root_write_only() {
    let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    seed_granted_dirs_in(
        None,
        Path::new("/var/folders/xyz/T"),
        true,
        &search,
        &write,
        &[],
        &[],
    );
    // Write-only: the read side never gains the temp root.
    assert!(search.read().unwrap_or_else(|e| e.into_inner()).is_empty());
    assert_eq!(
        write.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
        &[PathBuf::from("/var/folders/xyz/T")]
    );
}

#[test]
fn seeding_uses_resolved_root_and_config_dirs() {
    let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let home = PathBuf::from("/relocated/.kervan");
    seed_granted_dirs_in(
        Some(home.clone()),
        Path::new("/tmp"),
        true,
        &search,
        &write,
        &["/extra/search".into()],
        &["/extra/write".into()],
    );
    assert_eq!(
        search.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
        &[home.clone(), PathBuf::from("/extra/search")]
    );
    assert_eq!(
        write.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
        &[home, PathBuf::from("/tmp"), PathBuf::from("/extra/write")]
    );
}

/// #1087: the shared cron/wake runner inherits the kit's headless
/// permission bridge exactly like background tasks — with a bridge on
/// the kit the runner config carries it (non-interactive, same
/// manager); a `read_only` kit without one stays permission-less.
#[test]
fn headless_runner_config_inherits_kit_permission_bridge() {
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let build = |kit: &engine::kit::HeadlessEngineKit| {
        headless_runner_config(
            HeadlessRunSpec {
                cwd: PathBuf::from("/tmp"),
                tools: vec![],
                api_client: Arc::clone(&api_client),
                model: "test-model".to_string(),
                thinking_config: ThinkingConfig::Disabled,
                append_system_prompt: None,
                session_id: "cron-test".to_string(),
                label: "cron",
                max_turns: CRON_MAX_TURNS,
                max_budget_usd: CRON_MAX_BUDGET_USD,
            },
            kit,
        )
    };

    // Default (read_only) kit: no bridge — permission-less as before.
    let bare = engine::kit::HeadlessEngineKit::for_test();
    assert!(bare.permission.is_none(), "test kit ships without a bridge");
    let config = build(&bare);
    assert!(
        config.services.permission.is_none(),
        "a bridge-less kit stays permission-less in the cron/wake runner"
    );

    // Inherit/bypass kit: the bridge flows through, non-interactive.
    let manager = Arc::new(tokio::sync::RwLock::new(
        permissions::manager::PermissionManager::new(Default::default()),
    ));
    let mut kit = engine::kit::HeadlessEngineKit::for_test();
    kit.permission = Some(permissions::PermissionBridge::headless(
        Arc::clone(&manager),
        Arc::new(std::sync::RwLock::new(Vec::new())),
        Arc::new(std::sync::RwLock::new(Vec::new())),
    ));
    let config = build(&kit);
    let carried = config
        .services
        .permission
        .expect("kit bridge must flow into the cron/wake runner");
    assert!(
        !carried.interactive,
        "headless bridge stays non-interactive"
    );
    assert!(Arc::ptr_eq(&carried.manager, &manager), "same manager");
}
