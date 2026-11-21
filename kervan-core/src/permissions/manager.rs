use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum PermissionMode {
    #[default]
    Default,
    Plan,
    BypassPermissions,
    Auto,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub tool_name: String,
    pub rule_content: Option<String>,
}

pub type ToolPermissionRulesBySource = HashMap<String, Vec<PermissionRule>>;

/// Deserialized from config `permissions` or legacy `extra["permissions"]`. Field defaults let
/// hand-edited or partial JSON load instead of silently falling back to a
/// fresh context (losing every rule).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolPermissionContext {
    pub mode: PermissionMode,
    /// Extra directories the Glob/Grep search tools may read beyond the
    /// project cwd. Interactive "Always allow" grants on out-of-cwd search
    /// prompts append here (live, and persisted when `persist_grants`), and
    /// the executor consults the same list before deciding to prompt.
    /// Entries are whatever scope the prompt named — a directory for
    /// directory prompts, the exact file for single-file approvals (issue
    /// #417: approving one file must never widen to its parent).
    #[serde(default)]
    pub additional_search_dirs: Vec<String>,
    /// Extra directories the FileWrite/FileEdit tools may WRITE beyond the
    /// project cwd — the write twin of `additional_search_dirs`. Grown only
    /// by interactive "Always allow" grants on out-of-cwd write prompts
    /// (live, and persisted when `persist_grants`); whole-tool allow rules
    /// never extend it, so an auto-allowed tool still cannot escape the
    /// write boundary. A single-file approval records exactly that file —
    /// never its parent directory (issue #417).
    #[serde(default)]
    pub additional_write_dirs: Vec<String>,
    pub always_allow_rules: ToolPermissionRulesBySource,
    pub always_deny_rules: ToolPermissionRulesBySource,
    pub always_ask_rules: ToolPermissionRulesBySource,
    /// Per-channel auto-allow knobs for clients that answer their own
    /// permission prompts (keyed by shared_session_id, e.g. "tui"). A missing
    /// key means auto-allow is ON, so legacy configs keep today's behavior.
    /// Enforcement is client-side; the daemon only stores and serves the map.
    #[serde(default)]
    pub auto_allow_channels: HashMap<String, bool>,
    /// How long a tool's interactive permission prompt waits for a user
    /// decision before the daemon auto-denies. Seconds (not a Duration) so
    /// hand-edited configs stay readable. The executor reads this live per
    /// prompt, so changes apply to every future prompt without a restart.
    #[serde(default = "default_ask_timeout_secs")]
    pub ask_timeout_secs: u64,
    /// When true, allow-always grants are written back to config.json. The
    /// executor reads this live per allow-always decision.
    #[serde(default = "default_persist_grants")]
    pub persist_grants: bool,
}

/// Default ask timeout (300s) — matches the pre-knob hardcoded value.
pub const DEFAULT_ASK_TIMEOUT_SECS: u64 = 300;

fn default_ask_timeout_secs() -> u64 {
    DEFAULT_ASK_TIMEOUT_SECS
}

fn default_persist_grants() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq)]
pub enum PermissionResult {
    Allow,
    Ask { message: String },
    Deny { message: String },
}

pub struct PermissionManager {
    /// The rule context. `Arc` so a headless bridge can derive a child
    /// manager (see [`Self::from_shared_context`]) that observes the live
    /// rules without sharing the interactive instance's headless overlay.
    context: Arc<RwLock<ToolPermissionContext>>,
    /// Runtime-only allow overlay for headless toolbelt seeds (issue #164).
    /// Written only by `seed_headless_toolbelt_allow`, which the headless
    /// bridge setup calls on a DERIVED child manager — never on the
    /// interactive session's instance — so seeded tools resolve to Allow on
    /// headless engines while interactive channels still prompt. Lives
    /// OUTSIDE `ToolPermissionContext`: never serialized, never persisted
    /// to config, invisible to `get_context`. Deny rules above still win.
    /// `pub(super)`: the seeding impl lives in `permissions::headless`.
    pub(super) headless_toolbelt_allow: RwLock<Vec<PermissionRule>>,
}

/// Simple glob matching with `*` wildcard.
/// `*` matches any sequence of characters (including empty).
fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern_bytes = pattern.as_bytes();
    let text_bytes = text.as_bytes();
    let p_len = pattern_bytes.len();
    let t_len = text_bytes.len();

    // DP approach: dp[i][j] = pattern[0..i] matches text[0..j]
    // Use two rows for space efficiency
    let mut prev = vec![false; t_len + 1];
    prev[0] = true;

    // Handle leading *s
    for &b in pattern_bytes.iter().take(p_len) {
        if b == b'*' {
            prev[0] = true;
        } else {
            break;
        }
    }

    // Fill first row: pattern[0..i] vs empty text is only true if all *
    // Already handled above for prev[0]; for j>0 with empty pattern it's false.

    // Actually, let's redo with a cleaner DP
    // dp[i][j] means pattern[0..i] matches text[0..j]
    let mut dp = vec![vec![false; t_len + 1]; p_len + 1];
    dp[0][0] = true;

    for i in 1..=p_len {
        if pattern_bytes[i - 1] == b'*' {
            dp[i][0] = dp[i - 1][0];
        }
    }

    for i in 1..=p_len {
        for j in 1..=t_len {
            if pattern_bytes[i - 1] == b'*' {
                // * matches zero chars (dp[i-1][j]) or one more char (dp[i][j-1])
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if pattern_bytes[i - 1].eq_ignore_ascii_case(&text_bytes[j - 1]) {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }

    dp[p_len][t_len]
}

/// Selects which parts of the serialized tool input a rule's content glob may
/// match. DENY rules stay conservative (match everything); ALLOW/ASK/headless
/// rules are restricted to the tool's canonical action field when it declares
/// one, so a decoy field can never satisfy an allow rule (#545).
#[derive(Clone, Copy)]
enum InputMatchScope<'a> {
    /// Match the full serialized input and every extracted command/path field.
    /// Used for DENY rules, which stay conservative.
    Unrestricted,
    /// Like [`Self::Unrestricted`], but shell commands containing chaining,
    /// substitution, or redirection cannot satisfy the rule unless the grant
    /// is the exact serialized input the operator approved. Used for
    /// ALLOW/ASK/headless rules on tools without a canonical action field.
    AllowLike,
    /// Match ONLY the value of this canonical action field.
    CanonicalField(&'a str),
}

/// The shell command a tool input carries, if any. A JSON object may name it
/// `command` or `cmd`; a bare (non-JSON) description is treated as the command
/// itself so direct callers cannot sidestep the chaining guard.
fn extracted_shell_command(description: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(description) {
        Ok(serde_json::Value::String(s)) => Some(s),
        Ok(value) => value
            .as_object()
            .and_then(|obj| obj.get("command").or_else(|| obj.get("cmd")))
            .and_then(|v| v.as_str())
            .map(str::to_string),
        Err(_) => Some(description.to_string()),
    }
    .filter(|s| !s.is_empty())
}

/// Check if a permission rule matches the given tool name and input description.
fn matches_rule(
    rule: &PermissionRule,
    tool_name: &str,
    input_description: Option<&str>,
    scope: InputMatchScope<'_>,
) -> bool {
    // Tool name must match (case-insensitive)
    if !rule.tool_name.eq_ignore_ascii_case(tool_name) {
        return false;
    }

    let Some(pattern) = &rule.rule_content else {
        // No content — the rule covers every invocation of the tool.
        return true;
    };
    // Interactive allow-always grants record the tool name as the rule
    // content; that means "this whole tool", not a glob over the input JSON.
    if pattern.eq_ignore_ascii_case(tool_name) {
        return true;
    }
    let Some(desc) = input_description else {
        return false;
    };

    match scope {
        InputMatchScope::CanonicalField(field) => {
            // Interactive allow-always grants persist the exact serialized
            // input as rule_content. Honor those grants so field scoping does
            // not silently invalidate them. An exact full-input match cannot
            // be satisfied by a decoy field.
            if pattern.as_str() == desc {
                return true;
            }
            // Restrictive: only the tool's canonical action field may satisfy
            // an allow rule. A decoy field (e.g. CronTool's `query`) must not
            // approve a destructive `operation`.
            let Ok(val) = serde_json::from_str::<serde_json::Value>(desc) else {
                return false;
            };
            val.get(field).and_then(|v| v.as_str()).is_some_and(|s| {
                // A canonical shell command that chains or substitutes a
                // second command must not ride an allow glob (#558).
                if is_shell_field(field) && pattern.as_str() != s && has_shell_control(s) {
                    return false;
                }
                glob_matches(pattern, s)
            })
        }
        InputMatchScope::AllowLike => {
            // An exact interactive grant approves these exact bytes, even if
            // they chain — the operator saw the full command in the prompt.
            if pattern.as_str() == desc {
                return true;
            }
            // Otherwise an allow/ask glob must not authorize a compound shell
            // command behind an allow-listed prefix (`git *` vs
            // `git status; rm -rf /`) (#558).
            if extracted_shell_command(desc).is_some_and(|cmd| has_shell_control(&cmd)) {
                return false;
            }
            matches_unrestricted(pattern, desc)
        }
        InputMatchScope::Unrestricted => {
            // Conservative: full serialized input plus common extracted
            // command/path strings. Kept for DENY rules, which must still
            // match a compound command so a dangerous operation cannot hide
            // behind chaining.
            matches_unrestricted(pattern, desc)
        }
    }
}

/// A tool input field whose value is a shell command.
fn is_shell_field(field: &str) -> bool {
    field.eq_ignore_ascii_case("command") || field.eq_ignore_ascii_case("cmd")
}

/// Whether `command` contains a shell control operator (chaining, piping,
/// substitution, redirection, escaping, brace expansion, or newline).
fn has_shell_control(command: &str) -> bool {
    crate::tools::skill_script_policy::contains_shell_control(command)
}

/// Legacy unrestricted matching: the serialized input, a bare string, or any
/// of the common extracted command/path fields may satisfy the glob.
fn matches_unrestricted(pattern: &str, desc: &str) -> bool {
    if glob_matches(pattern, desc) {
        return true;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(desc) else {
        return false;
    };
    if let Some(s) = val.as_str() {
        return glob_matches(pattern, s);
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    [
        "command",
        "cmd",
        "path",
        "file_path",
        "target",
        "url",
        "query",
    ]
    .iter()
    .filter_map(|key| obj.get(*key).and_then(|v| v.as_str()))
    .any(|s| glob_matches(pattern, s))
}

/// Whether any rule in a flat rule list matches (headless overlay lookup).
fn find_matching_rule_in_list(
    rules: &[PermissionRule],
    tool_name: &str,
    input_description: Option<&str>,
    scope: InputMatchScope<'_>,
) -> bool {
    rules
        .iter()
        .any(|rule| matches_rule(rule, tool_name, input_description, scope))
}

fn find_matching_rule_in_map(
    rules: &ToolPermissionRulesBySource,
    tool_name: &str,
    input_description: Option<&str>,
    scope: InputMatchScope<'_>,
) -> bool {
    rules
        .values()
        .any(|rule_list| find_matching_rule_in_list(rule_list, tool_name, input_description, scope))
}

impl PermissionManager {
    pub fn new(context: ToolPermissionContext) -> Self {
        Self {
            context: Arc::new(RwLock::new(context)),
            headless_toolbelt_allow: RwLock::new(Vec::new()),
        }
    }

    /// Shared-handle constructor for headless-derived managers: the child
    /// and its parent mutate and observe the SAME rule context (inherit
    /// semantics), while each keeps its own headless overlay. See
    /// [`Self::headless_toolbelt_child`].
    pub(super) fn from_shared_context(context: Arc<RwLock<ToolPermissionContext>>) -> Self {
        Self {
            context,
            headless_toolbelt_allow: RwLock::new(Vec::new()),
        }
    }

    /// The shared context handle (headless derivation seam — see
    /// [`Self::from_shared_context`]).
    pub(super) fn shared_context(&self) -> Arc<RwLock<ToolPermissionContext>> {
        Arc::clone(&self.context)
    }

    fn read_context(&self) -> std::sync::RwLockReadGuard<'_, ToolPermissionContext> {
        self.context.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_context(&self) -> std::sync::RwLockWriteGuard<'_, ToolPermissionContext> {
        self.context.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Check permission for a tool invocation.
    ///
    /// Evaluation order:
    /// 1. Deny rules (highest priority)
    /// 2. Headless toolbelt overlay (runtime seeds; only a derived headless
    ///    manager ever carries entries)
    /// 3. Allow rules
    /// 4. Ask rules (before bypass so configured asks cannot be skipped)
    /// 5. Bypass mode
    /// 6. Mode-specific defaults
    /// 7. Default: Ask
    pub fn check_permission(
        &self,
        tool_name: &str,
        input_description: Option<&str>,
    ) -> PermissionResult {
        self.check_permission_with_read_only(tool_name, input_description, None, false)
    }

    /// Like [`Self::check_permission`], but scopes ALLOW/ASK/headless rule
    /// matching to `permission_field` (the tool's canonical action field) when
    /// present. DENY rules stay unrestricted regardless, so a decoy field can
    /// still trigger a deny but never an allow (#545).
    pub fn check_permission_with_field(
        &self,
        tool_name: &str,
        input_description: Option<&str>,
        permission_field: Option<&str>,
    ) -> PermissionResult {
        self.check_permission_with_read_only(tool_name, input_description, permission_field, false)
    }

    /// Full check used by the executor. `is_read_only` is the tool's declared
    /// property, so Plan mode never grants based on a tool-name substring: an
    /// MCP tool named `...search_replace` is not read-only just because its
    /// name contains "Search" (issue #558).
    pub fn check_permission_with_read_only(
        &self,
        tool_name: &str,
        input_description: Option<&str>,
        permission_field: Option<&str>,
        is_read_only: bool,
    ) -> PermissionResult {
        let allow_scope = match permission_field {
            Some(field) => InputMatchScope::CanonicalField(field),
            None => InputMatchScope::AllowLike,
        };
        let ctx = self.read_context();

        // Step 1: Check deny rules first (highest priority). Conservative:
        // DENY matches every field, never scoped to the canonical field.
        if find_matching_rule_in_map(
            &ctx.always_deny_rules,
            tool_name,
            input_description,
            InputMatchScope::Unrestricted,
        ) {
            return PermissionResult::Deny {
                message: format!("Tool '{}' is denied by permission rules", tool_name),
            };
        }

        // Step 2: Headless toolbelt overlay (issue #164). Only a manager
        // derived for a headless bridge ever carries entries, so interactive
        // sessions still prompt; the deny rules above stay authoritative.
        if find_matching_rule_in_list(
            &self
                .headless_toolbelt_allow
                .read()
                .unwrap_or_else(|e| e.into_inner()),
            tool_name,
            input_description,
            allow_scope,
        ) {
            return PermissionResult::Allow;
        }

        // Step 3: Check allow rules
        if find_matching_rule_in_map(
            &ctx.always_allow_rules,
            tool_name,
            input_description,
            allow_scope,
        ) {
            return PermissionResult::Allow;
        }

        // Step 4: Check ask rules before the bypass short-circuit — an
        // explicitly configured ask must win even in BypassPermissions mode.
        if find_matching_rule_in_map(
            &ctx.always_ask_rules,
            tool_name,
            input_description,
            allow_scope,
        ) {
            return PermissionResult::Ask {
                message: format!(
                    "Tool '{}' requires permission (matched ask rule)",
                    tool_name
                ),
            };
        }

        // Step 5: In BypassPermissions mode, allow all remaining non-denied,
        // non-ask tools.
        if ctx.mode == PermissionMode::BypassPermissions {
            return PermissionResult::Allow;
        }

        // Step 6: Plan mode - allow only tools that declare themselves read-only.
        if ctx.mode == PermissionMode::Plan {
            if is_read_only {
                return PermissionResult::Allow;
            }
            return PermissionResult::Ask {
                message: format!("Tool '{}' requires permission in Plan mode", tool_name),
            };
        }

        // Step 7: Default - Ask
        PermissionResult::Ask {
            message: format!("Tool '{}' requires permission", tool_name),
        }
    }

    /// Update the permission context using a closure.
    pub fn update_context(&self, updater: impl FnOnce(&mut ToolPermissionContext)) {
        let mut ctx = self.write_context();
        updater(&mut ctx);
    }

    /// Get a clone of the current permission context.
    pub fn get_context(&self) -> ToolPermissionContext {
        self.read_context().clone()
    }

    /// Add an "always allow" rule for a specific tool from a given source.
    pub fn add_allow_always_rule(
        &self,
        source: &str,
        tool_name: &str,
        rule_content: Option<String>,
    ) {
        let mut ctx = self.write_context();
        let rules = ctx
            .always_allow_rules
            .entry(source.to_string())
            .or_default();
        // Repeated grants of the same rule must not accumulate forever.
        if !rules
            .iter()
            .any(|r| r.tool_name == tool_name && r.rule_content == rule_content)
        {
            rules.push(PermissionRule {
                tool_name: tool_name.to_string(),
                rule_content,
            });
        }
    }

    /// Add a rule to the specified category ("allow", "deny", "ask").
    pub fn add_rule(
        &self,
        category: &str,
        source: &str,
        tool_name: &str,
        rule_content: Option<String>,
    ) -> Result<(), String> {
        let mut ctx = self.write_context();
        let rule = PermissionRule {
            tool_name: tool_name.to_string(),
            rule_content,
        };
        match category.to_ascii_lowercase().as_str() {
            "allow" | "always_allow" => {
                ctx.always_allow_rules
                    .entry(source.to_string())
                    .or_default()
                    .push(rule);
                Ok(())
            }
            "deny" | "always_deny" => {
                ctx.always_deny_rules
                    .entry(source.to_string())
                    .or_default()
                    .push(rule);
                Ok(())
            }
            "ask" | "always_ask" => {
                ctx.always_ask_rules
                    .entry(source.to_string())
                    .or_default()
                    .push(rule);
                Ok(())
            }
            other => Err(format!(
                "Invalid permission category '{other}'. Expected 'allow', 'deny', or 'ask'."
            )),
        }
    }

    /// Remove matching rules from all categories or a specific category.
    pub fn remove_rule(
        &self,
        category: Option<&str>,
        tool_name: &str,
        rule_content: Option<&str>,
    ) -> usize {
        let mut ctx = self.write_context();
        let mut removed = 0;

        let filter_rules = |map: &mut ToolPermissionRulesBySource| -> usize {
            let mut count = 0;
            for rules in map.values_mut() {
                let initial_len = rules.len();
                rules.retain(|r| {
                    let tool_match =
                        r.tool_name.eq_ignore_ascii_case(tool_name) || tool_name == "*";
                    let content_match = match (rule_content, &r.rule_content) {
                        (Some(target), Some(content)) => target == content || target == "*",
                        (Some(_), None) => false,
                        (None, _) => true,
                    };
                    !(tool_match && content_match)
                });
                count += initial_len - rules.len();
            }
            count
        };

        match category.map(|c| c.to_ascii_lowercase()) {
            Some(ref c) if c == "allow" || c == "always_allow" => {
                removed += filter_rules(&mut ctx.always_allow_rules);
            }
            Some(ref c) if c == "deny" || c == "always_deny" => {
                removed += filter_rules(&mut ctx.always_deny_rules);
            }
            Some(ref c) if c == "ask" || c == "always_ask" => {
                removed += filter_rules(&mut ctx.always_ask_rules);
            }
            _ => {
                removed += filter_rules(&mut ctx.always_allow_rules);
                removed += filter_rules(&mut ctx.always_deny_rules);
                removed += filter_rules(&mut ctx.always_ask_rules);
            }
        }

        removed
    }

    /// Set the permission mode.
    pub fn set_mode(&self, mode: PermissionMode) {
        let mut ctx = self.write_context();
        ctx.mode = mode;
    }

    /// Replace the active tool permission context in-place.
    pub fn set_context(&self, context: ToolPermissionContext) {
        let mut ctx = self.write_context();
        *ctx = context;
    }
}

impl Default for ToolPermissionContext {
    fn default() -> Self {
        Self {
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
}

impl Default for PermissionManager {
    fn default() -> Self {
        Self::new(ToolPermissionContext::default())
    }
}

impl ToolPermissionContext {
    /// The prompt timeout as a Duration, guarding against a hand-edited
    /// zero value (which would deny every prompt instantly).
    pub fn ask_timeout_duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.ask_timeout_secs.max(1))
    }
}

#[cfg(test)]
mod tests {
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
    fn allow_glob_does_not_authorize_a_compound_shell_command() {
        let mut ctx = empty_context();
        ctx.always_allow_rules.insert(
            "user".to_string(),
            vec![PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: Some("git *".to_string()),
            }],
        );
        let manager = PermissionManager::new(ctx);

        for command in [
            "git status; rm -rf /",
            "git status && curl http://evil.example",
            "git log | sh",
            "git show $(whoami)",
            "git log > /etc/passwd",
        ] {
            let input = serde_json::json!({ "command": command }).to_string();
            assert!(
                matches!(
                    manager.check_permission("Bash", Some(&input)),
                    PermissionResult::Ask { .. }
                ),
                "allow glob must not authorize {command:?}"
            );
        }

        let plain = serde_json::json!({ "command": "git status" }).to_string();
        assert_eq!(
            manager.check_permission("Bash", Some(&plain)),
            PermissionResult::Allow
        );
    }

    #[test]
    fn exact_interactive_grant_still_allows_the_approved_command() {
        let input = serde_json::json!({ "command": "git status && echo done" }).to_string();
        let mut ctx = empty_context();
        ctx.always_allow_rules.insert(
            "user".to_string(),
            vec![PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: Some(input.clone()),
            }],
        );
        let manager = PermissionManager::new(ctx);
        assert_eq!(
            manager.check_permission("Bash", Some(&input)),
            PermissionResult::Allow
        );
    }

    #[test]
    fn deny_rule_still_matches_a_compound_shell_command() {
        let mut ctx = empty_context();
        ctx.always_deny_rules.insert(
            "user".to_string(),
            vec![PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: Some("*rm -rf*".to_string()),
            }],
        );
        let manager = PermissionManager::new(ctx);
        let input = serde_json::json!({ "command": "git status; rm -rf /" }).to_string();
        assert!(matches!(
            manager.check_permission("Bash", Some(&input)),
            PermissionResult::Deny { .. }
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
                message: "Tool 'mcp__srv__search_replace' requires permission in Plan mode"
                    .to_string()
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
}
