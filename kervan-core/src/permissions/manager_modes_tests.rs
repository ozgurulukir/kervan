use super::tests::empty_context;
use super::*;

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

/// Regression (issue #681): the wire parser must refuse what it cannot honour.
/// A `Some(Default)` fallback made `permissions.setMode` answer success and
/// persist a mode the operator never had — the same lie as the retracted
/// `"Auto"` — so every unsupported string is `None` and the caller errors.
#[test]
fn parse_mode_str_refuses_every_unsupported_mode() {
    assert_eq!(
        parse_mode_str("auto"),
        None,
        "retracted mode must not resolve"
    );
    assert_eq!(parse_mode_str("AUTO"), None);
    assert_eq!(parse_mode_str("bogus"), None);
    assert_eq!(parse_mode_str(""), None);
    assert_eq!(parse_mode_str("bypass-permissions"), None);
    assert_eq!(parse_mode_str("readonly"), None);
}

#[test]
fn parse_mode_str_accepts_every_documented_mode() {
    assert_eq!(parse_mode_str("default"), Some(PermissionMode::Default));
    assert_eq!(parse_mode_str("Default"), Some(PermissionMode::Default));
    assert_eq!(parse_mode_str("plan"), Some(PermissionMode::Plan));
    assert_eq!(parse_mode_str("PLAN"), Some(PermissionMode::Plan));
    assert_eq!(
        parse_mode_str("bypass"),
        Some(PermissionMode::BypassPermissions)
    );
    assert_eq!(
        parse_mode_str("BypassPermissions"),
        Some(PermissionMode::BypassPermissions)
    );
}
