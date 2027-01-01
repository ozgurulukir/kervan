use super::*;

pub(super) fn empty_context() -> ToolPermissionContext {
    ToolPermissionContext {
        mode: PermissionMode::Default,
        additional_search_dirs: Vec::new(),
        additional_write_dirs: Vec::new(),
        always_allow_rules: HashMap::new(),
        always_deny_rules: HashMap::new(),
        always_ask_rules: HashMap::new(),
        auto_allow_channels: HashMap::new(),
        ask_timeout_secs: DEFAULT_ASK_TIMEOUT_SECS,
        allow_temp_scratch_writes: true,
        persist_grants: true,
    }
}

// --- glob_matches tests ---

#[test]
fn test_glob_exact_match() {
    assert!(glob_matches("hello", "hello"));
    assert!(!glob_matches("hello", "world"));
}

#[test]
fn test_glob_star_matches_any() {
    assert!(glob_matches("*", "anything"));
    assert!(glob_matches("*", ""));
    assert!(glob_matches("git *", "git push origin main"));
    assert!(glob_matches("git *", "git status"));
    assert!(!glob_matches("git *", "npm install"));
}

#[test]
fn test_glob_star_in_middle() {
    assert!(glob_matches("a*c", "abc"));
    assert!(glob_matches("a*c", "aXYZc"));
    assert!(!glob_matches("a*c", "aXYZd"));
}

#[test]
fn test_glob_multiple_stars() {
    assert!(glob_matches("a*b*c", "aXbYc"));
    assert!(glob_matches("a*b*c", "abc"));
    assert!(glob_matches("*a*", "xax"));
    assert!(glob_matches("*a*", "a"));
}

#[test]
fn test_glob_case_insensitive() {
    assert!(glob_matches("Git", "git"));
    assert!(glob_matches("GIT *", "git push"));
}

#[test]
fn test_glob_large_input_o1_space() {
    let large_text = format!("prefix {} suffix", "a".repeat(100_000));
    let large_pattern = format!("prefix *{}* suffix", "a".repeat(1_000));
    assert!(glob_matches(&large_pattern, &large_text));
    assert!(!glob_matches(&large_pattern, &"b".repeat(100_000)));
}

// --- matches_rule tests ---

#[test]
fn test_rule_matches_tool_name_only() {
    let rule = PermissionRule {
        tool_name: "Bash".to_string(),
        rule_content: None,
    };
    assert!(matches_rule(
        &rule,
        "Bash",
        None,
        InputMatchScope::Unrestricted
    ));
    assert!(matches_rule(
        &rule,
        "bash",
        None,
        InputMatchScope::Unrestricted
    ));
    assert!(matches_rule(
        &rule,
        "Bash",
        Some("anything"),
        InputMatchScope::Unrestricted
    ));
    assert!(!matches_rule(
        &rule,
        "FileRead",
        None,
        InputMatchScope::Unrestricted
    ));
}

#[test]
fn test_rule_matches_with_content_pattern() {
    let rule = PermissionRule {
        tool_name: "Bash".to_string(),
        rule_content: Some("git *".to_string()),
    };
    assert!(matches_rule(
        &rule,
        "Bash",
        Some("git push origin main"),
        InputMatchScope::Unrestricted
    ));
    assert!(matches_rule(
        &rule,
        "Bash",
        Some("git status"),
        InputMatchScope::Unrestricted
    ));
    assert!(!matches_rule(
        &rule,
        "Bash",
        Some("npm install"),
        InputMatchScope::Unrestricted
    ));
    assert!(!matches_rule(
        &rule,
        "Bash",
        None,
        InputMatchScope::Unrestricted
    ));
}

#[test]
fn canonical_shell_field_ignores_a_chained_command() {
    let rule = PermissionRule {
        tool_name: "Bash".to_string(),
        rule_content: Some("git *".to_string()),
    };
    let chained = serde_json::json!({ "command": "git status; rm -rf /" }).to_string();
    assert!(!matches_rule(
        &rule,
        "Bash",
        Some(&chained),
        InputMatchScope::CanonicalField("command")
    ));
    let plain = serde_json::json!({ "command": "git status" }).to_string();
    assert!(matches_rule(
        &rule,
        "Bash",
        Some(&plain),
        InputMatchScope::CanonicalField("command")
    ));
}

#[test]
fn canonical_shell_field_treats_quoted_sql_parens_as_literal() {
    // #1549: `COUNT(*)` inside a quoted argument is not a subshell, so a
    // `sqlite3 *` allow glob still authorizes it; an unquoted or genuinely
    // substituting command behind the same prefix does not ride the rule.
    let rule = PermissionRule {
        tool_name: "Bash".to_string(),
        rule_content: Some("sqlite3 *".to_string()),
    };
    let sql = serde_json::json!({ "command": "sqlite3 db \"SELECT COUNT(*) FROM t\"" }).to_string();
    assert!(matches_rule(
        &rule,
        "Bash",
        Some(&sql),
        InputMatchScope::CanonicalField("command")
    ));
    let subshell =
        serde_json::json!({ "command": "sqlite3 db \"SELECT 1\"; (rm -rf /)" }).to_string();
    assert!(!matches_rule(
        &rule,
        "Bash",
        Some(&subshell),
        InputMatchScope::CanonicalField("command")
    ));
    let subst = serde_json::json!({ "command": "sqlite3 \"$(id)\"" }).to_string();
    assert!(!matches_rule(
        &rule,
        "Bash",
        Some(&subst),
        InputMatchScope::CanonicalField("command")
    ));
}

#[test]
fn allow_rule_ignores_decoy_fields_when_canonical_field_is_declared() {
    // CronTool's canonical action field is `operation`. An allow rule for
    // `list` must NOT auto-approve a destructive `remove` that merely
    // carries a decoy `query: "list"` (#545).
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "CronTool".to_string(),
            rule_content: Some("list".to_string()),
        }],
    );
    let manager = PermissionManager::new(ctx);
    let decoy_remove = r#"{"operation":"remove","query":"list","job_id":"victim"}"#;

    // Unrestricted matching (DENY path) still sees the decoy — conservative.
    let snapshot = manager.get_context();
    assert!(find_matching_rule_in_map(
        &snapshot.always_allow_rules,
        "CronTool",
        Some(decoy_remove),
        InputMatchScope::Unrestricted,
    ));
    // Scoped to `operation`, the decoy cannot satisfy the allow rule.
    assert!(matches!(
        manager.check_permission_with_field("CronTool", Some(decoy_remove), Some("operation"),),
        PermissionResult::Ask { .. }
    ));
    // The genuine `list` operation is still allowed.
    assert_eq!(
        manager.check_permission_with_field(
            "CronTool",
            Some(r#"{"operation":"list"}"#),
            Some("operation"),
        ),
        PermissionResult::Allow
    );
}

#[test]
fn allow_always_full_input_grant_survives_canonical_field_scoping() {
    // "Always allow" persists the exact serialized input as rule_content.
    // Field scoping must not invalidate such grants, while a decoy field
    // must still be rejected and a different input must not be broadened.
    let exact = r#"{"job_id":"victim","operation":"remove"}"#;
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "CronTool".to_string(),
            rule_content: Some(exact.to_string()),
        }],
    );
    let manager = PermissionManager::new(ctx);
    assert_eq!(
        manager.check_permission_with_field("CronTool", Some(exact), Some("operation")),
        PermissionResult::Allow
    );
    assert!(matches!(
        manager.check_permission_with_field(
            "CronTool",
            Some(r#"{"job_id":"other","operation":"remove"}"#),
            Some("operation"),
        ),
        PermissionResult::Ask { .. }
    ));
}

// --- PermissionManager tests ---

#[test]
fn test_deny_rule_priority_over_allow() {
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: None,
        }],
    );
    ctx.always_deny_rules.insert(
        "system".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: None,
        }],
    );

    let manager = PermissionManager::new(ctx);
    let result = manager.check_permission("Bash", None);
    assert!(matches!(result, PermissionResult::Deny { .. }));
}

// --- state-root instruction/config write protection (#1097) ---

fn protected_manager(root: &std::path::Path) -> PermissionManager {
    let mut manager = PermissionManager::new(empty_context());
    manager.enable_state_root_write_protection(root.to_path_buf());
    manager
}

fn write_input(path: &str) -> String {
    serde_json::json!({ "file_path": path, "content": "x" }).to_string()
}

#[test]
fn state_root_agents_and_config_writes_are_denied_before_rules_and_bypass() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(".kervan");
    std::fs::create_dir_all(&root).unwrap();
    let manager = protected_manager(&root);
    // Even a whole-tool allow rule + bypass cannot widen the protection:
    // it is evaluated with the built-in deny, before both.
    manager.write_context().mode = PermissionMode::BypassPermissions;
    manager.write_context().always_allow_rules.insert(
        "FileWrite".to_string(),
        vec![PermissionRule {
            tool_name: "FileWrite".to_string(),
            rule_content: None,
        }],
    );
    for name in ["AGENTS.md", "config.json"] {
        let target = root.join(name);
        let result =
            manager.check_permission("FileWrite", Some(&write_input(&target.to_string_lossy())));
        assert!(
            matches!(result, PermissionResult::Deny { .. }),
            "write to state-root {name} must be denied, got {result:?}"
        );
    }
    // FileEdit goes through the same manager gate (executor passes the
    // serialized JSON input, exactly like FileWrite above).
    let edit = manager.check_permission(
        "FileEdit",
        Some(&write_input(&root.join("config.json").to_string_lossy())),
    );
    assert!(matches!(edit, PermissionResult::Deny { .. }));
}

#[test]
fn state_root_protection_leaves_other_state_and_project_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(".kervan");
    std::fs::create_dir_all(&root).unwrap();
    let manager = protected_manager(&root);
    // Other state-root files stay writable (the seed boundary is unchanged).
    let scratch = root.join("sessions").join("note.md");
    let result =
        manager.check_permission("FileWrite", Some(&write_input(&scratch.to_string_lossy())));
    assert!(
        !matches!(result, PermissionResult::Deny { .. }),
        "ordinary state-root scratch must not be denied, got {result:?}"
    );
    // A project AGENTS.md/config.json with the same basename is untouched:
    // the protection is anchored at the state root, not lexical.
    let project = dir.path().join("project");
    for name in ["AGENTS.md", "config.json"] {
        let target = project.join(name);
        let result =
            manager.check_permission("FileWrite", Some(&write_input(&target.to_string_lossy())));
        assert!(
            !matches!(result, PermissionResult::Deny { .. }),
            "project {name} must not be denied, got {result:?}"
        );
    }
}

#[test]
fn unprotected_manager_keeps_legacy_behavior_for_state_root_files() {
    // `Default` (library/test callers, no daemon startup) carries no
    // protection, so the predicate can only fire where startup armed it.
    let manager = PermissionManager::default();
    let result = manager.check_permission(
        "FileWrite",
        Some(&write_input("/nonexistent-home/.kervan/config.json")),
    );
    assert!(!matches!(result, PermissionResult::Deny { .. }));
}
