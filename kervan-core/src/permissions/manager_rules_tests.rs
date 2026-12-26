use super::tests::empty_context;
use super::*;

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
fn an_existing_bash_rule_covers_the_shell_rename() {
    // Operators have `permissions.allow: [{"tool_name":"Bash", ...}]` in
    // config.json. Renaming the surface must not silently stop those rules
    // from matching, or headless runs fail closed with no error (#870).
    let mut ctx = empty_context();
    ctx.always_allow_rules.insert(
        "config".to_string(),
        vec![PermissionRule {
            tool_name: "Bash".to_string(),
            rule_content: Some("git *".to_string()),
        }],
    );
    let manager = PermissionManager::new(ctx);

    assert_eq!(
        manager.check_permission("Shell", Some("git status")),
        PermissionResult::Allow
    );
    assert_eq!(
        manager.check_permission("Bash", Some("git status")),
        PermissionResult::Allow
    );
    assert!(matches!(
        manager.check_permission("Shell", Some("npm install")),
        PermissionResult::Ask { .. }
    ));

    // Removal is alias-aware too: `kervan permissions remove Shell` drops the
    // old `Bash` entry rather than leaving an unreachable rule behind.
    assert_eq!(manager.remove_rule(None, "Shell", Some("git *")), Ok(1));
    assert!(manager.get_context().always_allow_rules["config"].is_empty());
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
fn add_allow_always_rule_dedupes_a_legacy_shell_alias() {
    let manager = PermissionManager::new(ToolPermissionContext::default());
    manager.add_allow_always_rule("user", "Bash", None);
    manager.add_allow_always_rule("user", "Shell", None);

    let ctx = manager.get_context();
    assert_eq!(
        ctx.always_allow_rules["user"].len(),
        1,
        "the old Bash and canonical Shell whole-tool grants are the same rule"
    );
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
    // Missing key => empty map; clients (via permissions.info)
    // treat a missing channel as auto-allow ON (legacy behavior).
    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["auto_allow_channels"], serde_json::json!({}));

    let ctx: ToolPermissionContext =
        serde_json::from_value(serde_json::json!({"auto_allow_channels": {"web": false}}))
            .expect("knob-only json must deserialize");
    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["auto_allow_channels"]["web"], false);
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

#[test]
fn temp_scratch_knob_defaults_on_and_round_trips() {
    // #1082: configs without the key deserialize to ON (existing behavior
    // never sees the knob), and an explicit false round-trips so an
    // operator can restore the cwd + state-root boundary.
    let ctx: ToolPermissionContext =
        serde_json::from_value(serde_json::json!({})).expect("empty json must deserialize");
    assert!(ctx.allow_temp_scratch_writes);

    let ctx: ToolPermissionContext = serde_json::from_value(serde_json::json!({
        "allow_temp_scratch_writes": false
    }))
    .expect("knob json must deserialize");
    assert!(!ctx.allow_temp_scratch_writes);

    let serialized = serde_json::to_value(&ctx).expect("serialize");
    assert_eq!(serialized["allow_temp_scratch_writes"], false);
}

#[test]
fn remove_rule_rejects_invalid_category_without_mutating_rules() {
    let manager = PermissionManager::new(empty_context());
    manager
        .add_rule("allow", "user", "Bash", Some("git *".to_string()))
        .unwrap();
    manager
        .add_rule("deny", "user", "Bash", Some("rm *".to_string()))
        .unwrap();
    manager
        .add_rule("ask", "user", "Bash", Some("cargo *".to_string()))
        .unwrap();

    let err = manager
        .remove_rule(Some("alow"), "Bash", None)
        .expect_err("typo category must be rejected");
    assert!(err.contains("Invalid permission category 'alow'"));

    let ctx = manager.get_context();
    assert_eq!(ctx.always_allow_rules["user"].len(), 1);
    assert_eq!(ctx.always_deny_rules["user"].len(), 1);
    assert_eq!(ctx.always_ask_rules["user"].len(), 1);
}

#[test]
fn remove_rule_none_category_removes_across_all_three_categories() {
    let manager = PermissionManager::new(empty_context());
    manager
        .add_rule("allow", "user", "Bash", Some("git *".to_string()))
        .unwrap();
    manager
        .add_rule("deny", "user", "Bash", Some("git *".to_string()))
        .unwrap();
    manager
        .add_rule("ask", "user", "Bash", Some("git *".to_string()))
        .unwrap();

    assert_eq!(manager.remove_rule(None, "Bash", Some("git *")), Ok(3));
    let ctx = manager.get_context();
    assert!(ctx.always_allow_rules["user"].is_empty());
    assert!(ctx.always_deny_rules["user"].is_empty());
    assert!(ctx.always_ask_rules["user"].is_empty());
}

#[test]
fn add_rule_deduplicates_identical_rules_across_categories() {
    let manager = PermissionManager::new(empty_context());
    for category in ["allow", "deny", "ask"] {
        manager
            .add_rule(category, "user", "Bash", Some("git *".to_string()))
            .unwrap();
        manager
            .add_rule(category, "user", "Bash", Some("git *".to_string()))
            .unwrap();
        manager.add_rule(category, "user", "Bash", None).unwrap();
    }

    let ctx = manager.get_context();
    assert_eq!(ctx.always_allow_rules["user"].len(), 2);
    assert_eq!(ctx.always_deny_rules["user"].len(), 2);
    assert_eq!(ctx.always_ask_rules["user"].len(), 2);
}

#[test]
fn add_rule_dedupes_case_and_shell_alias_variants() {
    // add_rule must dedupe by the same tool-name equivalence as
    // add_allow_always_rule/remove_rule: "bash", "Bash" and the canonical
    // "Shell" name are one tool, so re-adding under a variant must not
    // accumulate a second rule for the same content.
    let manager = PermissionManager::new(empty_context());
    manager
        .add_rule("allow", "user", "Bash", Some("git *".to_string()))
        .unwrap();
    manager
        .add_rule("allow", "user", "bash", Some("git *".to_string()))
        .unwrap();
    manager
        .add_rule("allow", "user", "Shell", Some("git *".to_string()))
        .unwrap();
    manager.add_rule("allow", "user", "shell", None).unwrap();
    manager.add_rule("allow", "user", "BASH", None).unwrap();

    let ctx = manager.get_context();
    let rules = &ctx.always_allow_rules["user"];
    assert_eq!(rules.len(), 2, "equivalent tool names must not accumulate");
    assert!(rules
        .iter()
        .any(|r| r.rule_content == Some("git *".to_string())));
    assert!(rules.iter().any(|r| r.rule_content.is_none()));
}
