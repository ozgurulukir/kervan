//! team_permission_tests (split from startup.rs).
use super::*;

use crate::config::TeamToolPermissions;
use crate::permissions::manager::{PermissionMode, PermissionResult};

fn teams_with(policy: TeamToolPermissions) -> crate::config::TeamsConfig {
    crate::config::TeamsConfig {
        tool_permissions: policy,
        ..Default::default()
    }
}

#[tokio::test]
async fn read_only_enforces_deny_and_ask_rules_while_blocking_mutating_tools() {
    let mut cfg = KervanConfig::default();
    cfg.extra.insert(
        "permissions".to_string(),
        serde_json::json!({
            "always_deny_rules": {
                "system": [{"tool_name": "FileRead", "rule_content": null}]
            },
            "always_ask_rules": {
                "system": [{"tool_name": "Grep", "rule_content": null}]
            },
            "always_allow_rules": {
                "user": [{"tool_name": "Bash", "rule_content": null}]
            }
        }),
    );
    let (_gate, manager) = build_permission_state(&cfg).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::ReadOnly),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &[],
    )
    .await
    .expect("read_only must resolve a headless bridge so deny/ask rules apply");

    assert!(!bridge.interactive);
    assert!(!bridge.auto_grant_worktree_root);
    // Deny rules on read-only tools are enforced.
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("FileRead", None),
        PermissionResult::Deny { .. }
    ));
    // Explicit ask rules on read-only tools are enforced (fails closed on headless).
    assert!(matches!(
        bridge.manager.read().await.check_permission("Grep", None),
        PermissionResult::Ask { .. }
    ));
    // Parent always_allow_rules on mutating tools are ignored in ReadOnly mode.
    assert!(matches!(
        bridge.manager.read().await.check_permission("Bash", None),
        PermissionResult::Ask { .. }
    ));
    // Mid-session deny rules propagate immediately to the ReadOnly bridge.
    manager.write().await.update_context(|ctx| {
        ctx.always_deny_rules
            .entry("runtime".to_string())
            .or_default()
            .push(permissions::manager::PermissionRule {
                tool_name: "Glob".to_string(),
                rule_content: None,
            });
    });
    assert!(matches!(
        bridge.manager.read().await.check_permission("Glob", None),
        PermissionResult::Deny { .. }
    ));
}

#[tokio::test]
async fn inherit_shares_the_live_rules_and_is_not_interactive() {
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Inherit),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &[],
    )
    .await
    .expect("inherit must resolve a bridge");

    assert!(!bridge.interactive);
    // Shared rule context (a derived headless child, not the same
    // manager instance): a rule added to the daemon's manager (e.g. an
    // interactive AllowAlways grant) reaches sub-agents without a
    // restart.
    manager
        .write()
        .await
        .add_allow_always_rule("user", "Bash", None);
    assert_eq!(
        bridge.manager.read().await.check_permission("Bash", None),
        PermissionResult::Allow
    );
}

// --- Worktree-scoped runtime grants (#1332) ---

#[tokio::test]
async fn auto_grant_knob_is_stamped_onto_inherit_and_bypass_bridges() {
    let empty_search = permissions::GrantedSearchDirs::default();
    let empty_write = permissions::GrantedWriteDirs::default();
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;

    for policy in [TeamToolPermissions::Inherit, TeamToolPermissions::Bypass] {
        let mut teams = teams_with(policy);
        teams.auto_grant_worktree_root = false;
        let off = build_team_permission_bridge(&teams, &manager, &empty_search, &empty_write, &[])
            .await
            .expect("bridge");
        assert!(!off.auto_grant_worktree_root, "default stays off");

        teams.auto_grant_worktree_root = true;
        let on = build_team_permission_bridge(&teams, &manager, &empty_search, &empty_write, &[])
            .await
            .expect("bridge");
        assert!(on.auto_grant_worktree_root, "knob stamped from config");
        // Nothing is scoped at startup: dispatch scopes per worktree agent.
        assert!(on.worktree_root.is_none());
    }

    // read_only never enables auto_grant_worktree_root, whatever the knob says.
    let mut read_only = teams_with(TeamToolPermissions::ReadOnly);
    read_only.auto_grant_worktree_root = true;
    let ro_bridge =
        build_team_permission_bridge(&read_only, &manager, &empty_search, &empty_write, &[])
            .await
            .expect("read_only bridge");
    assert!(!ro_bridge.auto_grant_worktree_root);
}

// --- Headless toolbelt seeding (issue #164) ---

#[tokio::test]
async fn inherit_seeds_declared_mailbox_toolbelt_headless_only() {
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Inherit),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &["mailbox".to_string()],
    )
    .await
    .expect("inherit must resolve a bridge");

    let send_input = r#"{"action":"send","to":"self","body":"status_ping"}"#;
    // The mandated send leg resolves to Allow — no Ask, so the headless
    // executor no longer fails closed on the harness toolbelt.
    assert_eq!(
        bridge
            .manager
            .read()
            .await
            .check_permission("mailbox", Some(send_input)),
        PermissionResult::Allow
    );
    // Case-insensitive whole-tool coverage.
    assert_eq!(
        bridge
            .manager
            .read()
            .await
            .check_permission("Mailbox", None),
        PermissionResult::Allow
    );

    // The interactive session's manager does NOT carry the seed: it
    // still prompts for mailbox (headless-only scoping).
    assert!(matches!(
        manager
            .read()
            .await
            .check_permission("mailbox", Some(send_input)),
        PermissionResult::Ask { .. }
    ));
    // Runtime-only seed: never persisted with the context.
    assert!(manager
        .read()
        .await
        .get_context()
        .always_allow_rules
        .is_empty());
}

#[tokio::test]
async fn inherit_without_declaration_keeps_mailbox_fail_closed() {
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
    // Empty declaration (fixture loop disabled or no toolbelt entries).
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Inherit),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &[],
    )
    .await
    .expect("inherit must resolve a bridge");

    // Uncovered Ask → the headless executor still fails closed.
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("mailbox", None),
        PermissionResult::Ask { .. }
    ));
}

#[tokio::test]
async fn deny_rule_beats_the_headless_toolbelt_seed() {
    let mut cfg = KervanConfig::default();
    cfg.extra.insert(
        "permissions".to_string(),
        serde_json::json!({
            "always_deny_rules": {
                "system": [{"tool_name": "mailbox", "rule_content": null}]
            }
        }),
    );
    let (_gate, manager) = build_permission_state(&cfg).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Inherit),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &["mailbox".to_string()],
    )
    .await
    .expect("inherit must resolve a bridge");

    // Deny rules stay authoritative over the runtime seed.
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("mailbox", None),
        PermissionResult::Deny { .. }
    ));
}

#[tokio::test]
async fn toolbelt_names_outside_the_safe_list_gain_nothing() {
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Inherit),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &["Bash".to_string(), "FileWrite".to_string()],
    )
    .await
    .expect("inherit must resolve a bridge");

    // Only headless-safe tools may be seeded: Bash/FileWrite stay gated.
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("Bash", Some("rm -rf /")),
        PermissionResult::Ask { .. }
    ));
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("FileWrite", None),
        PermissionResult::Ask { .. }
    ));
}

#[tokio::test]
async fn bypass_snapshots_context_and_never_touches_the_main_mode() {
    let mut cfg = KervanConfig::default();
    cfg.extra.insert(
        "permissions".to_string(),
        serde_json::json!({
            "always_deny_rules": {
                "system": [{"tool_name": "Bash", "rule_content": null}]
            }
        }),
    );
    let (_gate, manager) = build_permission_state(&cfg).await;
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Bypass),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &[],
    )
    .await
    .expect("bypass must resolve a bridge");

    assert!(!bridge.interactive);
    // NOT the shared manager: flipping the mode must not leak into the
    // interactive main session.
    assert!(!Arc::ptr_eq(&bridge.manager, &manager));

    // Deny rules survive the snapshot; everything else is allowed.
    assert!(matches!(
        bridge.manager.read().await.check_permission("Bash", None),
        PermissionResult::Deny { .. }
    ));
    assert_eq!(
        bridge
            .manager
            .read()
            .await
            .check_permission("FileWrite", None),
        PermissionResult::Allow
    );

    // The daemon's own manager keeps Default mode with the deny rule.
    let main_ctx = manager.read().await.get_context();
    assert_eq!(main_ctx.mode, PermissionMode::Default);
    assert!(matches!(
        manager.read().await.check_permission("Bash", None),
        PermissionResult::Deny { .. }
    ));
    assert!(matches!(
        manager.read().await.check_permission("FileWrite", None),
        PermissionResult::Ask { .. }
    ));

    // Mid-session always_deny_rules added to the parent propagate immediately
    // to the Bypass bridge (live shared context, not a startup snapshot).
    manager.write().await.update_context(|ctx| {
        ctx.always_deny_rules
            .entry("runtime".to_string())
            .or_default()
            .push(permissions::manager::PermissionRule {
                tool_name: "FileWrite".to_string(),
                rule_content: None,
            });
    });
    assert!(matches!(
        bridge
            .manager
            .read()
            .await
            .check_permission("FileWrite", None),
        PermissionResult::Deny { .. }
    ));
}

/// #1097: the production Bypass snapshot must inherit the daemon
/// manager's armed state-root protection — a snapshot built purely
/// from the rule context carries `state_root_protected: None` and
/// would let team sub-agents rewrite the state-root instruction and
/// config files (the persistence channel the step-0 deny closes).
/// Pins the `build_team_permission_bridge` construction path (not a
/// mode flip on an armed manager): an armed parent manager, a Bypass
/// bridge, protected files denied, ordinary project files still
/// allowed under bypass.
#[tokio::test]
async fn bypass_bridge_inherits_state_root_write_protection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(".kervan");
    let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
    manager
        .write()
        .await
        .enable_state_root_write_protection(root.clone());
    let bridge = build_team_permission_bridge(
        &teams_with(TeamToolPermissions::Bypass),
        &manager,
        &permissions::GrantedSearchDirs::default(),
        &permissions::GrantedWriteDirs::default(),
        &[],
    )
    .await
    .expect("bypass must resolve a bridge");

    let guard = bridge.manager.read().await;
    for protected in [root.join("config.json"), root.join("AGENTS.md")] {
        let input = serde_json::json!({
            "file_path": protected.to_string_lossy(),
            "content": "x"
        })
        .to_string();
        assert!(
            matches!(
                guard.check_permission("FileWrite", Some(&input)),
                PermissionResult::Deny { .. }
            ),
            "FileWrite to {} must be denied under the bypass bridge",
            protected.display()
        );
        assert!(
            matches!(
                guard.check_permission("FileEdit", Some(&input)),
                PermissionResult::Deny { .. }
            ),
            "FileEdit to {} must be denied under the bypass bridge",
            protected.display()
        );
    }
    // Ordinary project files stay allowed under bypass: the
    // protection is anchored to the state root, not a basename ban.
    let ordinary = serde_json::json!({
        "file_path": dir.path().join("project/AGENTS.md").to_string_lossy(),
        "content": "x"
    })
    .to_string();
    assert_eq!(
        guard.check_permission("FileWrite", Some(&ordinary)),
        PermissionResult::Allow
    );
}

#[tokio::test]
async fn permission_state_seeds_rules_from_config_extra() {
    let mut cfg = KervanConfig::default();
    cfg.extra.insert(
        "permissions".to_string(),
        serde_json::json!({
            "always_allow_rules": {
                "user": [{"tool_name": "Bash", "rule_content": "git *"}]
            },
            "ask_timeout_secs": 42
        }),
    );
    let (_gate, manager) = build_permission_state(&cfg).await;
    let ctx = manager.read().await.get_context();
    assert_eq!(ctx.ask_timeout_secs, 42);
    assert_eq!(
        manager
            .read()
            .await
            .check_permission("Bash", Some("git push")),
        PermissionResult::Allow
    );
}

#[test]
fn test_parse_cli_options_parses_config_model_profile_flags() {
    let args = vec![
        "kervan-core".to_string(),
        "--config".to_string(),
        "/etc/kervan/custom.json".to_string(),
        "--model".to_string(),
        "claude-3-opus-20240229".to_string(),
        "--profile".to_string(),
        "production".to_string(),
    ];
    let action = parse_cli_options(&args).unwrap();
    let opts = match action {
        CliAction::Run(o) => o,
        _ => panic!("expected CliAction::Run"),
    };
    assert_eq!(
        opts.config_path,
        Some(PathBuf::from("/etc/kervan/custom.json"))
    );
    assert_eq!(opts.cli_model, Some("claude-3-opus-20240229".to_string()));
    assert_eq!(opts.cli_profile, Some("production".to_string()));
}

#[test]
fn test_parse_cli_options_equals_syntax() {
    let args = vec![
        "kervan-core".to_string(),
        "--config=/tmp/custom.json".to_string(),
        "--model=gpt-4o".to_string(),
        "--profile=fast".to_string(),
    ];
    let action = parse_cli_options(&args).unwrap();
    let opts = match action {
        CliAction::Run(o) => o,
        _ => panic!("expected CliAction::Run"),
    };
    assert_eq!(opts.config_path, Some(PathBuf::from("/tmp/custom.json")));
    assert_eq!(opts.cli_model, Some("gpt-4o".to_string()));
    assert_eq!(opts.cli_profile, Some("fast".to_string()));
}

#[test]
fn test_parse_cli_options_unknown_flag_errors() {
    let args = vec!["kervan-core".to_string(), "--recon".to_string()];
    let err = parse_cli_options(&args).unwrap_err();
    assert!(err.to_string().contains("unrecognized argument '--recon'"));
}

#[test]
fn test_parse_cli_options_unknown_subcommand_errors() {
    let args = vec!["kervan-core".to_string(), "unknown_sub".to_string()];
    let err = parse_cli_options(&args).unwrap_err();
    assert!(err
        .to_string()
        .contains("unrecognized argument 'unknown_sub'"));
}

#[test]
fn test_parse_cli_options_version_and_help() {
    let v1 = parse_cli_options(&["kervan-core".to_string(), "--version".to_string()]).unwrap();
    assert!(matches!(v1, CliAction::Version));
    let v2 = parse_cli_options(&["kervan-core".to_string(), "-V".to_string()]).unwrap();
    assert!(matches!(v2, CliAction::Version));
    let h1 = parse_cli_options(&["kervan-core".to_string(), "--help".to_string()]).unwrap();
    assert!(matches!(h1, CliAction::Help));
    let h2 = parse_cli_options(&["kervan-core".to_string(), "-h".to_string()]).unwrap();
    assert!(matches!(h2, CliAction::Help));
}

#[test]
fn test_parse_cli_options_rejects_empty_inline_values() {
    for flag in [
        "--cwd=",
        "--resume=",
        "--think=",
        "--sandbox=",
        "--config=",
        "--model=",
        "--profile=",
    ] {
        let err = parse_cli_options(&["kervan-core".to_string(), flag.to_string()]).unwrap_err();
        assert!(
            err.to_string().contains("Missing argument"),
            "{flag}: {err}"
        );
    }
}

#[test]
fn test_parse_cli_options_does_not_swallow_short_flags_as_values() {
    for flag in ["--cwd", "--resume", "--config", "--model", "--profile"] {
        let err = parse_cli_options(&[
            "kervan-core".to_string(),
            flag.to_string(),
            "-h".to_string(),
        ])
        .unwrap_err();
        assert!(
            err.to_string().contains("Missing argument"),
            "{flag}: {err}"
        );
    }
    // Optional-value flags leave short flags for the next iteration.
    assert!(matches!(
        parse_cli_options(&[
            "kervan-core".to_string(),
            "--think".to_string(),
            "-V".to_string()
        ])
        .unwrap(),
        CliAction::Version
    ));
    assert!(matches!(
        parse_cli_options(&[
            "kervan-core".to_string(),
            "--sandbox".to_string(),
            "-h".to_string()
        ])
        .unwrap(),
        CliAction::Help
    ));
}

#[test]
fn test_parse_cli_options_rejects_invalid_sandbox_modes_consistently() {
    for args in [
        vec!["kervan-core".to_string(), "--sandbox=bogus".to_string()],
        vec![
            "kervan-core".to_string(),
            "--sandbox".to_string(),
            "bogus".to_string(),
        ],
    ] {
        let err = parse_cli_options(&args).unwrap_err();
        assert!(
            err.to_string().contains("Unknown sandbox mode 'bogus'"),
            "{err}"
        );
    }
    // Negative numbers are values, not flags: they must reach validation
    // rather than silently falling back to the optional flag's default.
    let err = parse_cli_options(&[
        "kervan-core".to_string(),
        "--sandbox".to_string(),
        "-5".to_string(),
    ])
    .unwrap_err();
    assert!(
        err.to_string().contains("Unknown sandbox mode '-5'"),
        "{err}"
    );
}

#[test]
fn test_parse_cli_options_last_occurrence_wins() {
    let args = vec![
        "kervan-core".to_string(),
        "--model=first".to_string(),
        "--model".to_string(),
        "second".to_string(),
    ];
    let opts = match parse_cli_options(&args).unwrap() {
        CliAction::Run(o) => o,
        _ => panic!("expected CliAction::Run"),
    };
    assert_eq!(opts.cli_model, Some("second".to_string()));
}
