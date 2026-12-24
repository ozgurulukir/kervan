//! Declarative registry of configuration keys and the tiers allowed to write
//! them (issue #601). This module is the single source of truth for:
//!
//! - security classification (normal / privileged / secret),
//! - which of the four write tiers may touch a key (global, project, env, set),
//! - the expected value kind (guard-test input; parsing stays in apply arms).
//!
//! The legacy helpers in `config.rs` (secret / privileged / allowed checks and
//! `PROJECT_OVERRIDABLE_KEYS`) delegate here: one row, not four drifting edits.

use std::sync::LazyLock;

/// Security class of a configuration key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigKeyClass {
    Normal,
    Privileged,
    Secret,
}

/// Write tiers. A key may be written by any tier whose bit is set.
pub const TIER_GLOBAL: u8 = 1 << 0;
pub const TIER_PROJECT: u8 = 1 << 1;
pub const TIER_ENV: u8 = 1 << 2;
pub const TIER_SET: u8 = 1 << 3;

/// Expected JSON value kind; drives the guard tests (parsing lives in apply arms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigValueKind {
    String,
    U32,
    U64,
    F64,
    Bool,
    Enum,
    Opaque,
}

/// One row of the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigKeyDescriptor {
    /// Dotted path. A trailing `*` is a case-insensitive prefix wildcard.
    pub path: &'static str,
    pub class: ConfigKeyClass,
    pub tiers: u8,
    pub value: ConfigValueKind,
}

impl ConfigKeyDescriptor {
    fn matches(&self, key: &str) -> bool {
        if let Some(prefix) = self.path.strip_suffix('*') {
            key.starts_with(prefix)
        } else {
            key == self.path
        }
    }
}

/// Rows are `path, class, tier mask, value kind`. Mask: 1=global, 2=project,
/// 4=env, 8=config.set (sum). Exact entries must precede prefix wildcards.
macro_rules! descriptors {
    ($( $path:literal, $class:ident, $tiers:expr, $value:ident );* $(;)?) => {
        pub const CONFIG_KEY_DESCRIPTORS: &[ConfigKeyDescriptor] = &[
            $(ConfigKeyDescriptor {
                path: $path,
                class: ConfigKeyClass::$class,
                tiers: $tiers,
                value: ConfigValueKind::$value,
            }),*
        ];
    };
}

descriptors! {
    // model / budget (global, project, env, IPC)
    "model", Normal, 15, String;
    "primary_profile", Normal, 15, String;
    "max_turns", Normal, 15, U32;
    "max_budget_usd", Normal, 15, F64;
    "api_type", Normal, 13, String;
    // settable but deliberately NOT project-overridable
    "context_window", Normal, 9, U64;
    "auto_compact_threshold_ratio", Normal, 9, F64;
    "max_retries_per_model", Normal, 9, U32;
    "tool_output_threshold_chars", Normal, 9, U64;
    "project_instructions_max_total_bytes", Normal, 9, U64;
    "project_instructions_max_file_bytes", Normal, 9, U64;
    "bash_max_timeout_ms", Normal, 9, U64;
    "max_parallel_tools", Normal, 9, U64;
    "telemetry_enabled", Normal, 9, Bool;
    "telemetry_max_rows", Normal, 9, U64;
    "telemetry_retention_days", Normal, 9, U64;
    "mcp_enabled", Normal, 9, Bool;
    "mcp_startup_timeout_secs", Normal, 9, U64;
    "mcp_call_timeout_secs", Normal, 9, U64;
    "mcp_max_restarts", Normal, 9, U32;
    "micro_compact_min_age_secs", Normal, 9, U64;
    // session-registry retention (#805): daemon state-root maintenance,
    // so a workspace cannot rewrite the window over its own index.
    "session_retention_days", Normal, 9, U64;
    "session_prune_interval_hours", Normal, 9, U64;
    // archived-generation lifetime (#810): daemon state-root maintenance only.
    "session_archive_max_days", Normal, 9, U64;
    // live-transcript byte bound (#1171): daemon state-root maintenance only.
    "session_transcript_max_bytes", Normal, 9, U64;
    "turn_stall_threshold_secs", Normal, 9, U64;
    "micro_compact_min_chars", Normal, 9, U64;
    "system_prompt", Normal, 9, String;
    "openai_base_url", Normal, 9, String;
    // project-overridable team / catalog keys
    "teams.default_turn_limit", Normal, 11, U32;
    "teams.turn_limit", Normal, 11, U32;
    "teams.max_subagents_per_team", Normal, 11, U64;
    "teams.max_total_budget_usd", Normal, 11, F64;
    "teams.max_cost_per_agent", Normal, 11, F64;
    "teams.isolate_worktrees", Normal, 11, Bool;
    "teams.git_merge_strategy", Normal, 11, Enum;
    "teams.merge_strategy", Normal, 11, Enum;
    "catalog.fleet_visibility", Normal, 11, Enum;
    // privileged exact keys
    "bash_env_allowlist", Privileged, 9, Opaque;
    "teams.tool_permissions", Privileged, 9, Opaque;
    "teams.auto_grant_worktree_root", Privileged, 9, Bool;
    "wake.webhook_bind", Privileged, 9, String;
    "permissions", Privileged, 9, Opaque;
    "web.allowed_roots", Privileged, 9, Opaque;
    "gateways.web.allowed_roots", Privileged, 9, Opaque;
    // global-file-only rows: the bare `network` / `mesh` heads are replaced
    // only by editing the global file — config.set keeps rejecting them.
    "network", Privileged, 1, Opaque;
    "mesh", Privileged, 1, Opaque;
    // max_tokens: legacy "token" substring quirk — runtime class Secret (#601)
    "max_tokens", Secret, 1, U32;
    "mcp_allow_project_scope", Normal, 1, Bool;
    "trust_gate.enabled", Privileged, 9, Bool;
    "trust_gate.trusted_workspaces", Privileged, 1, Opaque;
    "trust_gate.allow_skill_scripts", Privileged, 1, Bool;
    // wildcard sections (exact entries above win)
    "catalog.*", Normal, 9, Opaque;
    "teams.*", Normal, 9, Opaque;
    "search.*", Normal, 9, Opaque;
    "image.*", Normal, 9, Opaque;
    "memory.*", Normal, 9, Opaque;
    "permissions.*", Privileged, 9, Opaque;
    "network.*", Privileged, 9, Opaque;
    "mesh.*", Privileged, 9, Opaque;
    "gateways.*", Normal, 9, Opaque;
    // preserves the legacy starts_with("wake.webhook_bind") privileged rule
    "wake.webhook_bind*", Privileged, 9, Opaque;
    "wake.*", Normal, 9, Opaque;
}

/// Substring patterns that classify a key as secret at any tier (one home).
pub const SECRET_PATTERNS: &[&str] = &[
    "api_key", "apikey", "api-key", "token", "secret", "password",
];

/// Most specific descriptor for `key`, or `None` if the key is unknown.
pub fn descriptor_for(key: &str) -> Option<&'static ConfigKeyDescriptor> {
    let lower = key.to_lowercase();
    if let Some(exact) = CONFIG_KEY_DESCRIPTORS
        .iter()
        .find(|d| !d.path.ends_with('*') && d.matches(&lower))
    {
        return Some(exact);
    }
    CONFIG_KEY_DESCRIPTORS
        .iter()
        .find(|d| d.path.ends_with('*') && d.matches(&lower))
}

/// Security class of `key`. Secret substring patterns take precedence over
/// everything else, including an explicit descriptor row.
pub fn class_of(key: &str) -> ConfigKeyClass {
    let lower = key.to_lowercase();
    if SECRET_PATTERNS.iter().any(|p| lower.contains(p)) {
        return ConfigKeyClass::Secret;
    }
    descriptor_for(key)
        .map(|d| d.class)
        .unwrap_or(ConfigKeyClass::Normal)
}

/// True when `key` may be written by `tier`.
pub fn tier_allows(key: &str, tier: u8) -> bool {
    if class_of(key) == ConfigKeyClass::Secret {
        return false;
    }
    descriptor_for(key).is_some_and(|d| d.tiers & tier != 0)
}

/// Exact (non-wildcard) keys the project tier may override, derived from the
/// registry — the single source behind `PROJECT_OVERRIDABLE_KEYS`. Secret
/// rows are excluded even with the project tier: fail-closed like `tier_allows`.
pub static PROJECT_OVERRIDABLE_KEYS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    CONFIG_KEY_DESCRIPTORS
        .iter()
        .filter(|d| {
            !d.path.ends_with('*')
                && d.tiers & TIER_PROJECT != 0
                && class_of(d.path) != ConfigKeyClass::Secret
        })
        .map(|d| d.path)
        .collect()
});

/// Human-readable tier name for diagnostics.
pub fn tier_name(tier: u8) -> &'static str {
    match tier {
        TIER_GLOBAL => "global config file",
        TIER_PROJECT => "project config",
        TIER_ENV => "environment",
        TIER_SET => "config.set",
        _ => "another tier",
    }
}
