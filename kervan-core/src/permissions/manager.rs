use crate::tools::trait_def::tool_names_equivalent;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub enum PermissionMode {
    #[default]
    Default,
    Plan,
    BypassPermissions,
}

impl<'de> Deserialize<'de> for PermissionMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        match s.as_str() {
            "Default" => Ok(PermissionMode::Default),
            "Plan" => Ok(PermissionMode::Plan),
            "BypassPermissions" => Ok(PermissionMode::BypassPermissions),
            "Auto" => {
                crate::log_lifecycle!(
                    warn,
                    "[permissions] WARNING: mode 'Auto' is not implemented; falling back to Default"
                );
                Ok(PermissionMode::Default)
            }
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["Default", "Plan", "BypassPermissions"],
            )),
        }
    }
}

/// Parse a wire/config mode string. `None` means "not a supported mode" — the
/// caller must refuse it rather than silently substituting `Default`, and the
/// legacy `"Auto"` value lands here because it is not implemented (#681).
pub fn parse_mode_str(mode: &str) -> Option<PermissionMode> {
    match mode.to_ascii_lowercase().as_str() {
        "default" => Some(PermissionMode::Default),
        "plan" => Some(PermissionMode::Plan),
        "bypass" | "bypasspermissions" => Some(PermissionMode::BypassPermissions),
        _ => None,
    }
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
    /// permission prompts (keyed by shared_session_id, e.g. "web"). A missing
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
    /// When true (default), the OS temp dir (`std::env::temp_dir()`) is
    /// seeded into the write boundary at startup so agent scratch writes
    /// need no grant (#1082). `false` restores the cwd + state-root
    /// boundary exactly. The seed is startup-time: flipping the knob takes
    /// effect on the next daemon restart; interactive grants are unaffected
    /// either way.
    #[serde(default = "default_allow_temp_scratch_writes")]
    pub allow_temp_scratch_writes: bool,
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

fn default_allow_temp_scratch_writes() -> bool {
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
    /// Resolved state root whose `AGENTS.md`/`config.json` agent writes
    /// are denied (#1097). Runtime-only like the headless overlay: never
    /// serialized, never in the persisted context. `None` (library/test
    /// callers that never armed it) leaves the legacy behavior intact;
    /// daemon startup arms it from `brand_home::home_opt()`. Derived
    /// headless children inherit the parent's root, so headless engines
    /// are protected exactly like interactive ones.
    state_root_protected: Option<std::path::PathBuf>,
    /// Optional per-instance mode override for derived managers (e.g. Bypass
    /// or ReadOnly team bridges) that share the parent's live rule context
    /// without mutating the parent's mode.
    mode_override: Option<PermissionMode>,
    /// When true, `always_allow_rules` from the shared context are skipped
    /// (used by `TeamToolPermissions::ReadOnly` so parent allow rules cannot
    /// grant mutating tools while deny/ask rules remain live).
    ignore_allow_rules: bool,
}

/// Simple glob matching with `*` wildcard (case-insensitive ASCII).
/// `*` matches any sequence of characters (including empty).
/// Uses a two-pointer backtracking scan in O(1) space.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < p.len() && p[pi].eq_ignore_ascii_case(&t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }

    pi == p.len()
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
    // Alias-aware, so an operator's old `Bash(...)` rule still covers `Shell` (#870).
    if !tool_names_equivalent(&rule.tool_name, tool_name) {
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

/// The scope ALLOW/ASK/headless rules are matched in: the tool's canonical
/// action field when it declares one, otherwise the conservative allow-like
/// scope (#545). Shared so the pre-check, the ASK step, and
/// [`PermissionManager::matches_explicit_ask_rule`] cannot drift apart.
fn allow_match_scope(permission_field: Option<&str>) -> InputMatchScope<'_> {
    match permission_field {
        Some(field) => InputMatchScope::CanonicalField(field),
        None => InputMatchScope::AllowLike,
    }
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
            state_root_protected: None,
            mode_override: None,
            ignore_allow_rules: false,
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
            state_root_protected: None,
            mode_override: None,
            ignore_allow_rules: false,
        }
    }

    /// Derive a child manager that shares this manager's live rule context
    /// and state-root write protection while overriding the effective
    /// [`PermissionMode`] on evaluation. Mid-session deny/ask rule updates
    /// propagate immediately without mutating the parent's mode.
    pub fn with_mode_override(&self, mode: PermissionMode) -> Self {
        let mut child = Self::from_shared_context(self.shared_context());
        if let Some(root) = self.state_root_write_protection_root() {
            child.enable_state_root_write_protection(root.to_path_buf());
        }
        child.mode_override = Some(mode);
        child
    }

    /// Derive a read-only child manager that shares this manager's live
    /// `always_deny_rules` and `always_ask_rules` (plus state-root write
    /// protection) while forcing [`PermissionMode::Default`] and ignoring
    /// `always_allow_rules`, so mutating tools always fail closed on headless
    /// bridges even if the interactive parent granted them.
    pub fn read_only_child(&self) -> Self {
        let mut child = self.with_mode_override(PermissionMode::Default);
        child.ignore_allow_rules = true;
        child
    }

    /// Arm state-root instruction/config write protection (#1097): the
    /// manager denies FileWrite/FileEdit to `<root>/AGENTS.md` and
    /// `<root>/config.json` at step 0, beside the built-in path deny.
    /// Daemon startup calls this with the resolved state root; without a
    /// root there is nothing to arm and startup simply skips the call.
    pub fn enable_state_root_write_protection(&mut self, root: std::path::PathBuf) {
        self.state_root_protected = Some(root);
    }

    /// The armed state-root protection root, if any (#1097). Used by
    /// headless derivation to inherit the parent's protection, and by
    /// tests as the arming seam. `pub` (not `pub(crate)`) because the
    /// bin crate's startup bridge construction inherits through it.
    pub fn state_root_write_protection_root(&self) -> Option<&std::path::Path> {
        self.state_root_protected.as_deref()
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
    /// 0. Built-in write-path deny (`.env`, `.git`, `.ssh`) and the
    ///    state-root instruction/config protection (#1097) — see
    ///    [`super::path_deny`]; unconditional, so no mode or rule widens it
    /// 1. Deny rules (highest priority of the configured rules)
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
        let allow_scope = allow_match_scope(permission_field);
        let ctx = self.read_context();

        // Step 0: Built-in write-path deny (#636). Unconditional by design:
        // it runs before the configured rules, the headless overlay and the
        // bypass short-circuit, so nothing can widen a write to a credential
        // file or to `.git`. See `super::path_deny` for the boundaries.
        if let Some(message) = super::path_deny::denied_write_target(tool_name, input_description) {
            return PermissionResult::Deny { message };
        }
        // Step 0b: state-root instruction/config protection (#1097),
        // armed at daemon startup. Same unconditional slot as the
        // built-in deny above, so no rule, overlay, or bypass widens it.
        if let Some(root) = self.state_root_protected.as_deref() {
            if let Some(message) =
                super::path_deny::denied_state_root_target(tool_name, input_description, root)
            {
                return PermissionResult::Deny { message };
            }
        }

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

        // Step 3: Check allow rules (skipped for ReadOnly-derived children)
        if !self.ignore_allow_rules
            && find_matching_rule_in_map(
                &ctx.always_allow_rules,
                tool_name,
                input_description,
                allow_scope,
            )
        {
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

        let effective_mode = self.mode_override.as_ref().unwrap_or(&ctx.mode);

        // Step 5: In BypassPermissions mode, allow all remaining non-denied,
        // non-ask tools.
        if *effective_mode == PermissionMode::BypassPermissions {
            return PermissionResult::Allow;
        }

        // Step 6: Plan mode - allow only tools that declare themselves read-only.
        if *effective_mode == PermissionMode::Plan {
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
        if !rules.iter().any(|r| {
            tool_names_equivalent(&r.tool_name, tool_name) && r.rule_content == rule_content
        }) {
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
        let target_map = match category.to_ascii_lowercase().as_str() {
            "allow" | "always_allow" => &mut ctx.always_allow_rules,
            "deny" | "always_deny" => &mut ctx.always_deny_rules,
            "ask" | "always_ask" => &mut ctx.always_ask_rules,
            other => {
                return Err(format!(
                    "Invalid permission category '{other}'. Expected 'allow', 'deny', or 'ask'."
                ));
            }
        };
        let rules = target_map.entry(source.to_string()).or_default();
        if !rules.iter().any(|r| {
            tool_names_equivalent(&r.tool_name, &rule.tool_name)
                && r.rule_content == rule.rule_content
        }) {
            rules.push(rule);
        }
        Ok(())
    }

    /// Remove matching rules from all categories or a specific category.
    pub fn remove_rule(
        &self,
        category: Option<&str>,
        tool_name: &str,
        rule_content: Option<&str>,
    ) -> Result<usize, String> {
        let mut ctx = self.write_context();
        let mut removed = 0;

        let filter_rules = |map: &mut ToolPermissionRulesBySource| -> usize {
            let mut count = 0;
            for rules in map.values_mut() {
                let initial_len = rules.len();
                rules.retain(|r| {
                    let tool_match =
                        tool_names_equivalent(&r.tool_name, tool_name) || tool_name == "*";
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
            None => {
                removed += filter_rules(&mut ctx.always_allow_rules);
                removed += filter_rules(&mut ctx.always_deny_rules);
                removed += filter_rules(&mut ctx.always_ask_rules);
            }
            Some(other) => {
                return Err(format!(
                    "Invalid permission category '{other}'. Expected 'allow', 'deny', or 'ask'."
                ));
            }
        }

        Ok(removed)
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

    /// Whether an operator-configured ASK rule matches this invocation.
    ///
    /// [`Self::check_permission_with_read_only`] answers `Ask` both when such
    /// a rule matched and when the invocation merely fell through every rule
    /// to the default (step 7), and those two must be treated differently:
    /// the executor may skip the prompt for a read-only tool on the default
    /// fall-through, but an explicit rule is the operator's decision point
    /// and must always prompt (issue #635). Matching uses exactly the scope
    /// of the ASK step, so the two can never disagree about the same input.
    pub fn matches_explicit_ask_rule(
        &self,
        tool_name: &str,
        input_description: Option<&str>,
        permission_field: Option<&str>,
    ) -> bool {
        let scope = allow_match_scope(permission_field);
        let ctx = self.read_context();
        find_matching_rule_in_map(&ctx.always_ask_rules, tool_name, input_description, scope)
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
            allow_temp_scratch_writes: true,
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
#[path = "manager_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "manager_modes_tests.rs"]
mod modes_tests;

#[cfg(test)]
#[path = "manager_rules_tests.rs"]
mod rules_tests;
