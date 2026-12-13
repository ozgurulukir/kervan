//! Headless toolbelt auto-allow seeding (issue #164).
//!
//! The fixture harness mandates `mailbox` on headless runs whose engines sit
//! behind a headless [`PermissionBridge`](super::PermissionBridge): an
//! uncovered Ask there fails closed instantly (no human can answer), so the
//! mandated send leg was denied 100% of the time. The fix is NOT a wildcard:
//! when a headless run's harness DECLARES a tool in its toolbelt, the
//! headless bridge setup seeds a whole-tool allow rule for it — but only for
//! tools on the headless-safe list below, only on the derived headless
//! manager, and never persisted.
//!
//! Scoping invariants (all regression-tested here and in
//! `startup::team_permission_tests`):
//! 1. Tool-name-scoped, never a wildcard: the rule model's narrowest
//!    whole-tool form (`rule_content: None` on one tool name).
//! 2. Safe-list intersection: a toolbelt name outside
//!    [`HEADLESS_TOOLBELT_AUTO_ALLOW_TOOLS`] gains nothing, so a harness
//!    declaring e.g. `Bash` stays gated.
//! 3. Headless-only: seeds live on the overlay of a manager derived via
//!    [`PermissionManager::headless_toolbelt_child`]; the interactive
//!    session's manager instance never carries them and keeps prompting.
//! 4. Non-declaring runs gain nothing: an empty/absent toolbelt seeds
//!    nothing, and runs whose allowlist excludes the tool never see it (the
//!    executor filters it out of their tool snapshot).
//! 5. Deny rules stay authoritative: the overlay is consulted after the
//!    deny pass in `PermissionManager::check_permission`.
//! 6. Runtime-only: the overlay lives outside `ToolPermissionContext`, so
//!    `get_context` (and config persistence) never sees it.

use super::manager::{PermissionManager, PermissionRule};

/// Tools a headless engine may auto-allow when its harness explicitly
/// declares them in the run's toolbelt. `mailbox` is the only entry because
/// it is the only tool whose headless denial is structural (the harness
/// mandates it where no human exists) AND it carries its own security stack
/// by design: per-field WireScrubber DLP on outbound content, a
/// receiver-side tier gate, the 256 KiB message cap, and a read-only inbox
/// snapshot (`MailboxTool::is_read_only` covers `inbox`).
const HEADLESS_TOOLBELT_AUTO_ALLOW_TOOLS: &[&str] = &["mailbox"];

impl PermissionManager {
    /// Seed whole-tool allow rules for `toolbelt` names that are on the
    /// headless-safe list. Intersection-only: names outside the list are
    /// ignored, an empty toolbelt seeds nothing, and repeated calls are
    /// idempotent. The rules land on this manager's runtime-only overlay —
    /// never in `ToolPermissionContext`, so they are never persisted to
    /// config and never visible to `get_context`.
    pub fn seed_headless_toolbelt_allow(&self, toolbelt: &[String]) {
        let mut overlay = self
            .headless_toolbelt_allow
            .write()
            .unwrap_or_else(|e| e.into_inner());
        for name in HEADLESS_TOOLBELT_AUTO_ALLOW_TOOLS {
            if !toolbelt.iter().any(|t| t.trim().eq_ignore_ascii_case(name)) {
                continue;
            }
            let rule = PermissionRule {
                tool_name: (*name).to_string(),
                rule_content: None,
            };
            if !overlay.iter().any(|r| r.tool_name == rule.tool_name) {
                overlay.push(rule);
            }
        }
    }

    /// Derive the manager a HEADLESS bridge runs on: it shares this
    /// manager's live rule context (inherit semantics preserved — config
    /// rules and mid-session grants reach headless engines without a
    /// restart) while keeping its own overlay, seeded for `toolbelt`. The
    /// interactive session's manager instance is never derived this way, so
    /// the seeds can never silence its prompts.
    pub fn headless_toolbelt_child(&self, toolbelt: &[String]) -> PermissionManager {
        let mut child = PermissionManager::from_shared_context(self.shared_context());
        // Headless engines inherit the parent's state-root protection
        // (#1097): a derived manager must not become the one path that
        // can rewrite the global instruction layer or the config.
        if let Some(root) = self.state_root_write_protection_root() {
            child.enable_state_root_write_protection(root.to_path_buf());
        }
        child.seed_headless_toolbelt_allow(toolbelt);
        child
    }

    /// Whether the headless overlay would allow `tool_name` (test seam).
    #[cfg(test)]
    pub(crate) fn headless_overlay_allows(&self, tool_name: &str) -> bool {
        let overlay = self
            .headless_toolbelt_allow
            .read()
            .unwrap_or_else(|e| e.into_inner());
        overlay.iter().any(|r| r.tool_name == tool_name)
    }

    /// How many rules the headless overlay carries (test seam).
    #[cfg(test)]
    pub(crate) fn headless_overlay_rule_count(&self) -> usize {
        self.headless_toolbelt_allow
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::manager::{PermissionManager, PermissionResult};
    use super::*;

    const SEND_INPUT: &str = r#"{"action":"send","to":"self","body":"ping"}"#;

    #[test]
    fn seeded_child_allows_mailbox_while_interactive_parent_still_asks() {
        let parent = PermissionManager::default();
        let child = parent.headless_toolbelt_child(&["mailbox".to_string()]);

        // Headless: the mandated send leg resolves to Allow — no Ask, so
        // the headless executor no longer fails closed.
        assert_eq!(
            child.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Allow
        );
        assert_eq!(
            child.check_permission("MAILBOX", None),
            PermissionResult::Allow
        );

        // Interactive: the parent instance never carries the seed, so the
        // channel still prompts.
        assert!(matches!(
            parent.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Ask { .. }
        ));
    }

    #[test]
    fn empty_or_undeclared_toolbelt_seeds_nothing() {
        let parent = PermissionManager::default();
        let child = parent.headless_toolbelt_child(&[]);
        assert!(matches!(
            child.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Ask { .. }
        ));

        let child = parent.headless_toolbelt_child(&["read".to_string()]);
        assert!(matches!(
            child.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Ask { .. }
        ));
        assert!(!child.headless_overlay_allows("mailbox"));
    }

    #[test]
    fn toolbelt_names_outside_the_safe_list_gain_nothing() {
        let parent = PermissionManager::default();
        let child = parent.headless_toolbelt_child(&[
            "mailbox".to_string(),
            "Bash".to_string(),
            "FileWrite".to_string(),
        ]);
        assert_eq!(
            child.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Allow
        );
        // Not on the safe list → still gated.
        assert!(matches!(
            child.check_permission("Bash", Some("rm -rf /")),
            PermissionResult::Ask { .. }
        ));
        assert!(matches!(
            child.check_permission("FileWrite", None),
            PermissionResult::Ask { .. }
        ));
    }

    #[test]
    fn deny_rule_beats_the_seed() {
        let mut ctx = super::super::manager::ToolPermissionContext::default();
        ctx.always_deny_rules.insert(
            "system".to_string(),
            vec![PermissionRule {
                tool_name: "mailbox".to_string(),
                rule_content: None,
            }],
        );
        let parent = PermissionManager::new(ctx);
        let child = parent.headless_toolbelt_child(&["mailbox".to_string()]);
        assert!(matches!(
            child.check_permission("mailbox", Some(SEND_INPUT)),
            PermissionResult::Deny { .. }
        ));
    }

    #[test]
    fn seeding_is_idempotent_and_never_persists() {
        let parent = PermissionManager::default();
        let child = parent.headless_toolbelt_child(&["mailbox".to_string()]);
        child.seed_headless_toolbelt_allow(&["mailbox".to_string()]);
        // One deduped entry, and the shared context is untouched: config
        // persistence (get_context) must never capture runtime seeds.
        assert_eq!(child.headless_overlay_rule_count(), 1);
        assert!(parent.get_context().always_allow_rules.is_empty());
        assert!(child.get_context().always_allow_rules.is_empty());
    }

    #[test]
    fn child_shares_the_live_context_with_the_parent() {
        // Inherit semantics: a rule added to the daemon's live manager
        // after derivation reaches the headless child without a restart.
        let parent = PermissionManager::default();
        let child = parent.headless_toolbelt_child(&["mailbox".to_string()]);
        assert!(matches!(
            child.check_permission("Bash", Some("git push")),
            PermissionResult::Ask { .. }
        ));
        parent.add_allow_always_rule("user", "Bash", Some("git *".to_string()));
        assert_eq!(
            child.check_permission("Bash", Some("git push")),
            PermissionResult::Allow
        );
        // ...and the overlay does not leak back into the parent.
        assert!(!parent.headless_overlay_allows("mailbox"));
    }
    #[test]
    fn headless_child_inherits_state_root_write_protection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".kervan");
        let mut parent = PermissionManager::default();
        parent.enable_state_root_write_protection(root.clone());
        let child = parent.headless_toolbelt_child(&[]);
        assert_eq!(
            child.state_root_write_protection_root(),
            Some(root.as_path())
        );
        let input = serde_json::json!({
            "file_path": root.join("AGENTS.md").to_string_lossy(),
            "content": "x"
        })
        .to_string();
        assert!(matches!(
            child.check_permission("FileWrite", Some(&input)),
            PermissionResult::Deny { .. }
        ));
    }
}
