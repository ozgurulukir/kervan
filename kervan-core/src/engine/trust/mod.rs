// Workspace Trust Gate (Phase 1: shadow mode).
//
// One substrate: a registry of trusted workspace directories, keyed by the
// SHA-256 of the CANONICAL workspace root (symlinks resolved, git work-tree
// toplevel preferred), persisted in the global config as `trust_gate`.
//
// Design invariants — each guards a known failure mode of trust prompts:
// - Fail closed when no operator can answer: with the gate enabled and an
//   untrusted workspace, a non-interactive startup refuses to run with
//   explicit remediation instead of silently auto-trusting.
// - Trust binds to the canonical git toplevel, not the launching subdir, so
//   sessions started from nested directories resolve to the same registry
//   entry instead of re-prompting (or double-granting) per subdir. One
//   exception guards dotfiles homes: when the nearest anchor IS the user's
//   home directory, subdirectories anchor to themselves — one grant must
//   never silently cover the whole home tree.
// - Trust is scoped (`full` vs `read-only`), not binary.
// - SECURITY LIMITATION: the recorded `git_remote` is a COINCIDENCE CHECK, not
//   a security boundary. It is read from `.git/config` inside the workspace
//   being judged, so a directory swapped in at the same canonical path that
//   preserves the origin URL passes the "unchanged" check. Bind entries to an
//   immutable identity before treating trust as tamper-proof; until then the
//   origin comparison only detects accidental moves, not a hostile swap.
// - The safe choice is the prompt default: Enter, EOF and unknown input all
//   exit instead of granting.
//
// Phase 1 ships the engine in shadow mode: `trust_gate.enabled` defaults to
// false, the gate never blocks, and untrusted workspaces only leave a
// `workspace.untrusted` audit record on the fleet event feed. Enforcement
// (interactive card / fail-closed) activates only when enabled=true; nothing
// in this module touches gateways or team execution. The gate seeds
// `PermissionBridge::trust_scope` — written here, consumed by permission
// resolution from Phase 2 (enforcement wiring) on.
//
// Layout: `registry` (canonicalization + persisted lookup/grant/revoke),
// `policy` (the pure decision function, card and display hygiene), `events`
// (fleet feed records). Shared vocabulary types live here.

mod events;
mod policy;
mod registry;

pub use events::{
    blocked_event, emit_to, granted_event, prompted_event, revoked_event, skill_blocked_event,
    skill_script_allowed_event, workspace_untrusted_event,
};
pub use policy::{
    block_message, gate, parse_trust_choice, sanitize_display, GateOutcome, TRUST_CARD_CHOICES,
    TRUST_CARD_INTRO,
};
pub use registry::{
    build_entry, canonicalize, detect_git_remote, lookup, path_sha256, revoke_from, upsert_entry_to,
};

/// Registry format version. Bumping it invalidates every existing entry: the
/// next session in a previously trusted workspace re-prompts (or, headless,
/// fails closed) and is re-granted under the new semantics.
pub const TRUST_MODEL_VERSION: u32 = 1;

/// How a workspace became trusted. `Env` marks the one-shot
/// `KERVAN_TRUST_WORKSPACE=1` escape hatch, which is never persisted.
/// Hand-edited config entries carry no `via`, so the serde default
/// attributes them to `Config`. `Web`/`Gateway` mark IPC grants made through
/// an authenticated surface (the web trust card / a gateway operator
/// command) — audit labels only; the security decision never depends on
/// them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustGrantVia {
    Interactive,
    Cli,
    Env,
    Web,
    Gateway,
    #[default]
    Config,
}

/// What a trusted workspace may do. Least privilege for hand-edited entries
/// defaults to `ReadOnly` — the operator can always widen it explicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustScope {
    #[default]
    ReadOnly,
    Full,
}

/// One persisted registry entry. The registry key is `path_sha256` — the
/// digest of the canonical workspace path — so entries survive cosmetic path
/// spelling differences but never alias a moved or renamed workspace.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrustedWorkspace {
    pub path_sha256: String,
    pub canonical_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_remote: Option<String>,
    #[serde(default)]
    pub scope: TrustScope,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub via: TrustGrantVia,
    /// Entries recorded under an older registry format are stale on sight.
    #[serde(default = "default_trust_model_version")]
    pub trust_model_version: u32,
}

fn default_trust_model_version() -> u32 {
    TRUST_MODEL_VERSION
}

/// Config section `trust_gate`. `enabled: false` (the default) is shadow
/// mode: the registry is consulted for audit only and nothing is enforced.
/// The section is NOT in `PROJECT_OVERRIDABLE_KEYS`, so a repo-local
/// `<cwd>/.kervan/config.json` can never grant trust to itself — only the
/// global config is authoritative.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrustGateConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub trusted_workspaces: Vec<TrustedWorkspace>,
    /// #334 (operator-approved policy B): opt-in allowance for Bash
    /// invocations that resolve EXCLUSIVELY to paths under an ACTIVATED
    /// skill's own directory, even inside a read-only trusted scope.
    /// DEFAULT OFF. Deliberately a GLOBAL knob: like the rest of this
    /// section it is not project-overridable, so a repo can never widen
    /// its own execution surface. Each permitted invocation emits a
    /// `skill.script_allowed` audit event; read-only enforcement is
    /// otherwise unchanged.
    #[serde(default)]
    pub allow_skill_scripts: bool,
}

/// Why a workspace is currently untrusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UntrustReason {
    /// No registry entry for this canonical path.
    New,
    /// The recorded origin URL no longer matches the workspace's current one.
    RemoteChanged {
        expected: String,
        actual: Option<String>,
    },
    /// A different path carries the recorded origin URL: the workspace moved.
    Moved { previous_path: String },
    /// The entry predates the current registry format.
    ModelVersion { entry_version: u32 },
}

/// Result of resolving a workspace path against the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustDecision {
    Trusted { scope: TrustScope },
    Untrusted { reason: UntrustReason },
}

/// Trust scope attached to a session's permission bridge. `Unchecked` marks
/// bridges the gate did not evaluate (shadow mode, internal sessions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrustScopeStatus {
    #[default]
    Unchecked,
    Trusted(TrustScope),
}

impl TrustScopeStatus {
    /// Whether this status enforces the read-only toolbelt at permission
    /// resolution: only an enforced `Trusted(ReadOnly)` seed denies mutating
    /// tools. `Unchecked` (shadow mode, internal sessions) and
    /// `Trusted(Full)` never do.
    pub fn enforces_read_only(&self) -> bool {
        matches!(self, TrustScopeStatus::Trusted(TrustScope::ReadOnly))
    }

    /// Wire spelling for the `subagent_task` `trust_scope` field (#1394).
    pub fn as_wire_str(&self) -> &'static str {
        match self {
            TrustScopeStatus::Unchecked => "unchecked",
            TrustScopeStatus::Trusted(TrustScope::ReadOnly) => "read-only",
            TrustScopeStatus::Trusted(TrustScope::Full) => "full",
        }
    }

    /// Strict parser for the inbound `subagent_task` `trust_scope` wire field.
    /// Unknown spellings return `None` so the worker fails closed instead of
    /// coercing a malformed claim into `Unchecked`.
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw {
            "unchecked" => Some(TrustScopeStatus::Unchecked),
            "read-only" => Some(TrustScopeStatus::Trusted(TrustScope::ReadOnly)),
            "full" => Some(TrustScopeStatus::Trusted(TrustScope::Full)),
            _ => None,
        }
    }
}

/// Map a gate outcome to the seed value carried on the permission bridge:
/// only an enforced `Allow` grants scope; shadow and blocked sessions stay
/// `Unchecked`.
pub fn seed_scope(outcome: &GateOutcome) -> TrustScopeStatus {
    match outcome {
        GateOutcome::Allow { scope, .. } => TrustScopeStatus::Trusted(*scope),
        _ => TrustScopeStatus::Unchecked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{load_config_from, save_config_to};

    #[test]
    fn legacy_config_loads_with_trust_defaults_and_keeps_extras() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        std::fs::write(
            &cfg_path,
            r#"{
  "model": "legacy-model",
  "unknown_future_knob": {"nested": true}
}"#,
        )
        .unwrap();

        let cfg = load_config_from(&cfg_path);
        assert_eq!(cfg.model, "legacy-model");
        assert!(
            !cfg.trust_gate.enabled,
            "missing section defaults to shadow"
        );
        assert!(cfg.trust_gate.trusted_workspaces.is_empty());
        assert!(cfg.extra.contains_key("unknown_future_knob"));

        // Round-trip: a granted entry survives save/reload, and the legacy
        // unknown field is preserved.
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let entry = build_entry(&ws, TrustScope::Full, TrustGrantVia::Cli);
        upsert_entry_to(&cfg_path, entry).unwrap();
        let reloaded = load_config_from(&cfg_path);
        assert_eq!(reloaded.trust_gate.trusted_workspaces.len(), 1);
        assert!(reloaded.extra.contains_key("unknown_future_knob"));
        assert_eq!(reloaded.model, "legacy-model");
        save_config_to(&reloaded, &cfg_path).unwrap();
    }

    #[test]
    fn trust_scope_status_seed_maps_only_enforced_allow() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let enabled = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![build_entry(&ws, TrustScope::ReadOnly, TrustGrantVia::Cli)],
        };
        assert_eq!(
            seed_scope(&gate(&enabled, &ws, false, false)),
            TrustScopeStatus::Trusted(TrustScope::ReadOnly)
        );

        let disabled = TrustGateConfig::default();
        assert_eq!(
            seed_scope(&gate(&disabled, &ws, false, true)),
            TrustScopeStatus::Unchecked
        );
        assert_eq!(
            seed_scope(&GateOutcome::Block {
                message: String::new()
            }),
            TrustScopeStatus::Unchecked
        );
    }
}
