use super::*;

fn empty_context() -> ToolPermissionContext {
    ToolPermissionContext {
        mode: PermissionMode::Default,
        additional_search_dirs: Vec::new(),
        additional_write_dirs: Vec::new(),
        always_allow_rules: HashMap::new(),
        always_deny_rules: HashMap::new(),
        always_ask_rules: HashMap::new(),
        auto_allow_channels: HashMap::new(),
        ask_timeout_secs: DEFAULT_ASK_TIMEOUT_SECS,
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

#[test]
fn test_allow_rule_returns_allow() {
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: None,
        }],
    );

    let manager = PermissionManager::new(ctx);
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
}

#[test]
fn test_no_rules_returns_ask() {
    let ctx = empty_context();
    let manager = PermissionManager::new(ctx);
    let result = manager.check_permission("Bash", None);
    assert!(matches!(result, PermissionResult::Ask { .. }));
}

#[test]
fn test_bypass_permissions_mode() {
    let mut ctx = empty_context();
    ctx.mode = PermissionMode::BypassPermissions;

    let manager = PermissionManager::new(ctx);
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
    assert_eq!(
        manager.check_permission("FileWrite", None),
        PermissionResult::Allow
    );
}

#[test]
fn test_bypass_mode_still_denies() {
    let mut ctx = empty_context();
    ctx.mode = PermissionMode::BypassPermissions;
    ctx.always_deny_rules.insert(
        "system".to_string(),
        vec![PermissionRule {
            tool_name: "DangerousTool".to_string(),
            rule_content: None,
        }],
    );

    let manager = PermissionManager::new(ctx);
    assert!(matches!(
        manager.check_permission("DangerousTool", None),
        PermissionResult::Deny { .. }
    ));
    // Other tools still allowed
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
}

#[test]
fn test_plan_mode_read_only_tools() {
    let mut ctx = empty_context();
    ctx.mode = PermissionMode::Plan;

    let manager = PermissionManager::new(ctx);
    let check =
        |tool: &str, ro: bool| manager.check_permission_with_read_only(tool, None, None, ro);

    // Tools that declare themselves read-only are auto-allowed...
    assert_eq!(check("GrepTool", true), PermissionResult::Allow);
    assert_eq!(check("GlobTool", true), PermissionResult::Allow);
    assert_eq!(check("WebSearch", true), PermissionResult::Allow);

    // ...even a tool whose name says nothing about being read-only.
    assert_eq!(check("CustomReader", true), PermissionResult::Allow);

    // A mutating tool is asked even if its name looks read-only: the
    // name is never consulted.
    assert_eq!(
        check("mcp__srv__search_replace", false),
        PermissionResult::Ask {
            message: "Tool 'mcp__srv__search_replace' requires permission in Plan mode".to_string()
        }
    );
    assert!(matches!(
        check("GrepTool", false),
        PermissionResult::Ask { .. }
    ));
    assert!(matches!(check("Bash", false), PermissionResult::Ask { .. }));
    assert!(matches!(
        check("FileWrite", false),
        PermissionResult::Ask { .. }
    ));
}

#[test]
fn bypass_mode_still_honours_always_ask_rules() {
    let mut ctx = empty_context();
    ctx.mode = PermissionMode::BypassPermissions;
    ctx.always_ask_rules.insert(
        "system".to_string(),
        vec![PermissionRule {
            tool_name: "DeployTool".to_string(),
            rule_content: None,
        }],
    );

    let manager = PermissionManager::new(ctx);
    assert!(matches!(
        manager.check_permission("DeployTool", None),
        PermissionResult::Ask { .. }
    ));
    // Unconfigured tools still bypass.
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
}

#[test]
fn test_wildcard_matching_in_rules() {
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("git *".to_string()),
        }],
    );

    let manager = PermissionManager::new(ctx);

    // Matches the wildcard pattern
    assert_eq!(
        manager.check_permission("Bash", Some("git push origin main")),
        PermissionResult::Allow
    );
    assert_eq!(
        manager.check_permission("Bash", Some("git status")),
        PermissionResult::Allow
    );

    // Does not match the pattern
    let result = manager.check_permission("Bash", Some("npm install"));
    assert!(matches!(result, PermissionResult::Ask { .. }));

    // No input description, rule has content -> no match
    let result = manager.check_permission("Bash", None);
    assert!(matches!(result, PermissionResult::Ask { .. }));
}

#[test]
fn test_deterministic_results() {
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("git *".to_string()),
        }],
    );

    let manager = PermissionManager::new(ctx);

    // Same input should always produce the same result
    for _ in 0..10 {
        assert_eq!(
            manager.check_permission("Bash", Some("git push")),
            PermissionResult::Allow
        );
        assert!(matches!(
            manager.check_permission("Bash", Some("npm install")),
            PermissionResult::Ask { .. }
        ));
    }
}

#[test]
fn test_update_context() {
    let ctx = empty_context();
    let manager = PermissionManager::new(ctx);

    // Initially no allow rules, should ask
    assert!(matches!(
        manager.check_permission("Bash", None),
        PermissionResult::Ask { .. }
    ));

    // Update context to add allow rule
    manager.update_context(|ctx| {
        ctx.always_allow_rules.insert(
            "user".to_string(),
            vec![PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: None,
            }],
        );
    });

    // Now should allow
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
}

#[test]
fn test_add_allow_always_rule() {
    let ctx = empty_context();
    let manager = PermissionManager::new(ctx);

    // Initially should ask
    assert!(matches!(
        manager.check_permission("Bash", None),
        PermissionResult::Ask { .. }
    ));

    // Add allow always rule
    manager.add_allow_always_rule("user", "Bash", None);

    // Now should allow
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );

    // Verify context was updated
    let updated_ctx = manager.get_context();
    assert_eq!(updated_ctx.always_allow_rules["user"].len(), 1);
    assert_eq!(updated_ctx.always_allow_rules["user"][0].tool_name, "Bash");
}

#[test]
fn test_add_allow_always_rule_with_content() {
    let ctx = empty_context();
    let manager = PermissionManager::new(ctx);

    manager.add_allow_always_rule("user", "Bash", Some("git *".to_string()));

    assert_eq!(
        manager.check_permission("Bash", Some("git push")),
        PermissionResult::Allow
    );
    // Without matching content, still asks
    assert!(matches!(
        manager.check_permission("Bash", Some("npm install")),
        PermissionResult::Ask { .. }
    ));
}

#[test]
fn test_allow_always_grant_with_tool_name_matches_any_input() {
    // The CLI's interactive [a] Always answer sends rule = tool name.
    // The executor checks against the serialized tool input JSON, so the
    // grant must match regardless of the input (regression: it stored
    // rule_content "Bash" and globbed it against the input, never
    // matching, so every subsequent call re-prompted).
    let ctx = empty_context();
    let manager = PermissionManager::new(ctx);

    manager.add_allow_always_rule("user", "Bash", Some("Bash".to_string()));

    assert_eq!(
        manager.check_permission("Bash", Some(r#"{"command":"echo hi"}"#)),
        PermissionResult::Allow
    );
    assert_eq!(
        manager.check_permission("Bash", None),
        PermissionResult::Allow
    );
    // Other tools are unaffected
    assert!(matches!(
        manager.check_permission("FileWrite", Some(r#"{"path":"x"}"#)),
        PermissionResult::Ask { .. }
    ));
}

#[test]
fn test_multiple_sources() {
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("git *".to_string()),
        }],
    );
    ctx.always_allow_rules.insert(
        "config".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("npm *".to_string()),
        }],
    );

    let manager = PermissionManager::new(ctx);

    assert_eq!(
        manager.check_permission("Bash", Some("git push")),
        PermissionResult::Allow
    );
    assert_eq!(
        manager.check_permission("Bash", Some("npm install")),
        PermissionResult::Allow
    );
    assert!(matches!(
        manager.check_permission("Bash", Some("rm -rf /")),
        PermissionResult::Ask { .. }
    ));
}

#[test]
fn test_ask_rules() {
    let mut ctx = empty_context();
    ctx.always_ask_rules.insert(
        "system".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: None,
        }],
    );

    let manager = PermissionManager::new(ctx);
    let result = manager.check_permission("Bash", None);
    assert!(matches!(result, PermissionResult::Ask { .. }));
}

#[test]
fn test_get_context_returns_clone() {
    let mut ctx = empty_context();
    ctx.mode = PermissionMode::Plan;

    let manager = PermissionManager::new(ctx);
    let retrieved = manager.get_context();
    assert_eq!(retrieved.mode, PermissionMode::Plan);
}

#[test]
fn add_allow_always_rule_dedupes_identical_rules() {
    let manager = PermissionManager::new(ToolPermissionContext::default());
    manager.add_allow_always_rule("user", "Bash", Some("git *".to_string()));
    manager.add_allow_always_rule("user", "Bash", Some("git *".to_string()));
    manager.add_allow_always_rule("user", "Bash", None);

    let ctx = manager.get_context();
    let rules = &ctx.always_allow_rules["user"];
    assert_eq!(rules.len(), 2, "identical rules must not accumulate");
    assert!(rules
        .iter()
        .any(|r| r.rule_content == Some("git *".to_string())));
    assert!(rules.iter().any(|r| r.rule_content.is_none()));
}

#[test]
fn context_deserializes_from_partial_json() {
    // Hand-edited or partial config must not silently drop every rule.
    let ctx: ToolPermissionContext = serde_json::from_value(serde_json::json!({
        "always_allow_rules": {
            "user": [{"tool_name": "Bash", "rule_content": "git *"}]
        }
    }))
    .expect("partial context must deserialize");
    assert_eq!(ctx.mode, PermissionMode::Default);
    assert!(ctx.additional_search_dirs.is_empty());
    assert!(ctx.additional_write_dirs.is_empty());
    assert_eq!(ctx.always_allow_rules["user"].len(), 1);
}

#[test]
fn additional_write_dirs_round_trip() {
    let ctx: ToolPermissionContext = serde_json::from_value(serde_json::json!({
        "additional_write_dirs": ["/tmp/build-output"]
    }))
    .expect("write dirs must deserialize");
    assert_eq!(
        ctx.additional_write_dirs,
        vec!["/tmp/build-output".to_string()]
    );
}

#[test]
fn auto_allow_channel_defaults_on_and_round_trips() {
    let ctx = empty_context();
    // Missing key => empty map; clients (the TUI, via permissions.info)
    // treat a missing channel as auto-allow ON (legacy behavior).
    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["auto_allow_channels"], serde_json::json!({}));

    let ctx: ToolPermissionContext =
        serde_json::from_value(serde_json::json!({"auto_allow_channels": {"tui": false}}))
            .expect("knob-only json must deserialize");
    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["auto_allow_channels"]["tui"], false);
}

#[test]
fn timeout_and_persist_knobs_default_and_round_trip() {
    // Partial config: knobs fall back to the historical hardcoded values.
    let ctx: ToolPermissionContext =
        serde_json::from_value(serde_json::json!({})).expect("empty json must deserialize");
    assert_eq!(ctx.ask_timeout_secs, 300);
    assert!(ctx.persist_grants);
    assert_eq!(ctx.ask_timeout_duration().as_secs(), 300);

    let ctx: ToolPermissionContext = serde_json::from_value(serde_json::json!({
        "ask_timeout_secs": 60,
        "persist_grants": false
    }))
    .expect("knob json must deserialize");
    assert_eq!(ctx.ask_timeout_secs, 60);
    assert!(!ctx.persist_grants);

    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["ask_timeout_secs"], 60);
    assert_eq!(serialized["persist_grants"], false);
}
