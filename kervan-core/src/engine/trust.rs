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
//   entry instead of re-prompting (or double-granting) per subdir.
// - Trust is scoped (`full` vs `read-only`), not binary.
// - The safe choice is the prompt default: Enter, EOF and unknown input all
//   exit instead of granting.
//
// Phase 1 ships the engine in shadow mode: `trust_gate.enabled` defaults to
// false, the gate never blocks, and untrusted workspaces only leave an
// `untrustedWorkspaceDetected` audit record on the fleet event feed.
// Enforcement (interactive card / fail-closed) activates only when
// enabled=true; nothing in this module touches gateways or team execution.

use crate::mesh::events_feed::{emit_global, EventKind, EventsFeed, FeedEvent};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Registry format version. Bumping it invalidates every existing entry: the
/// next session in a previously trusted workspace re-prompts (or, headless,
/// fails closed) and is re-granted under the new semantics.
pub const TRUST_MODEL_VERSION: u32 = 1;

/// How a workspace became trusted. `Env` marks the one-shot
/// `KERVAN_TRUST_WORKSPACE=1` escape hatch, which is never persisted.
/// Hand-edited config entries carry no `via`, so the serde default
/// attributes them to `Config`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustGrantVia {
    Interactive,
    Cli,
    Env,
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

/// Map a gate outcome to the seed value carried on the permission bridge:
/// only an enforced `Allow` grants scope; shadow and blocked sessions stay
/// `Unchecked`.
pub fn seed_scope(outcome: &GateOutcome) -> TrustScopeStatus {
    match outcome {
        GateOutcome::Allow { scope, .. } => TrustScopeStatus::Trusted(*scope),
        _ => TrustScopeStatus::Unchecked,
    }
}

/// Canonical workspace root for trust purposes: absolute path, symlinks
/// resolved (falling back to the deepest existing ancestor for paths that do
/// not exist yet), and — when the path lives inside a git work tree — the
/// toplevel directory holding the `.git` anchor.
pub fn canonicalize(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let resolved = resolve_existing_ancestors(&abs);
    git_toplevel(&resolved).unwrap_or(resolved)
}

/// Resolve symlinks for the deepest existing ancestor and re-append the
/// non-existent remainder, so a fresh (not-yet-created) workspace still
/// canonicalizes deterministically.
fn resolve_existing_ancestors(abs: &Path) -> PathBuf {
    if let Ok(p) = std::fs::canonicalize(abs) {
        return p;
    }
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs.to_path_buf();
    let resolved = loop {
        match std::fs::canonicalize(&cur) {
            Ok(p) => break p,
            Err(_) => match cur.file_name().map(|n| n.to_os_string()) {
                Some(name) => {
                    remainder.push(name);
                    cur.pop();
                }
                None => break cur,
            },
        }
    };
    remainder
        .into_iter()
        .rev()
        .fold(resolved, |acc, seg| acc.join(seg))
}

/// Nearest ancestor (including the path itself) holding a `.git` anchor —
/// directory for normal repos, file for worktrees and submodules. Pure path
/// walking, no subprocess, so it stays hermetic under tests.
fn git_toplevel(start: &Path) -> Option<PathBuf> {
    let mut cur = start.to_path_buf();
    loop {
        if cur.join(".git").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// SHA-256 hex digest of the canonical path — the registry key.
pub fn path_sha256(canonical: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Origin URL of the workspace's `origin` remote, if one can be determined.
/// `None` covers not-a-repo, no origin, and git failures alike — callers
/// treat "unknown" conservatively when comparing against a recorded remote.
pub fn detect_git_remote(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if url.is_empty() {
        None
    } else {
        Some(url)
    }
}

/// Resolve a workspace path against the registry. Lookup order:
/// 1. exact `path_sha256` hit → version check, then remote comparison;
/// 2. same recorded `git_remote` at a different canonical path → `Moved`;
/// 3. otherwise `New`.
pub fn lookup(registry: &[TrustedWorkspace], path: &Path) -> TrustDecision {
    let canonical = canonicalize(path);
    let sha = path_sha256(&canonical);
    if let Some(entry) = registry.iter().find(|e| e.path_sha256 == sha) {
        return finalize_entry(entry, &canonical);
    }
    // Moved detection needs a current remote to compare — skip the git
    // subprocess entirely when no entry ever recorded one.
    if registry.iter().any(|e| e.git_remote.is_some()) {
        if let Some(remote) = detect_git_remote(&canonical) {
            if let Some(prev) = registry
                .iter()
                .find(|e| e.git_remote.as_deref() == Some(remote.as_str()))
            {
                return TrustDecision::Untrusted {
                    reason: UntrustReason::Moved {
                        previous_path: prev.canonical_path.clone(),
                    },
                };
            }
        }
    }
    TrustDecision::Untrusted {
        reason: UntrustReason::New,
    }
}

fn finalize_entry(entry: &TrustedWorkspace, canonical: &Path) -> TrustDecision {
    if entry.trust_model_version != TRUST_MODEL_VERSION {
        return TrustDecision::Untrusted {
            reason: UntrustReason::ModelVersion {
                entry_version: entry.trust_model_version,
            },
        };
    }
    if let Some(expected) = &entry.git_remote {
        let actual = detect_git_remote(canonical);
        if actual.as_deref() != Some(expected.as_str()) {
            return TrustDecision::Untrusted {
                reason: UntrustReason::RemoteChanged {
                    expected: expected.clone(),
                    actual,
                },
            };
        }
    }
    TrustDecision::Trusted { scope: entry.scope }
}

/// Compute a registry entry for a path (no I/O beyond canonicalization and
/// remote detection — persistence is the caller's job).
pub fn build_entry(path: &Path, scope: TrustScope, via: TrustGrantVia) -> TrustedWorkspace {
    let canonical = canonicalize(path);
    TrustedWorkspace {
        path_sha256: path_sha256(&canonical),
        canonical_path: canonical.to_string_lossy().into_owned(),
        git_remote: detect_git_remote(&canonical),
        scope,
        added_at: chrono::Utc::now().to_rfc3339(),
        via,
        trust_model_version: TRUST_MODEL_VERSION,
    }
}

/// Insert or replace an entry (keyed by `path_sha256`) in the config file at
/// `config_path`, preserving every other config field.
pub fn upsert_entry_to(config_path: &Path, entry: TrustedWorkspace) -> Result<(), std::io::Error> {
    let mut cfg = crate::config::load_config_from(config_path);
    cfg.trust_gate
        .trusted_workspaces
        .retain(|e| e.path_sha256 != entry.path_sha256);
    cfg.trust_gate.trusted_workspaces.push(entry);
    crate::config::save_config_to(&cfg, config_path)
}

/// Remove the entry matching `path_or_sha` (a 64-hex digest, or any path
/// canonicalized the same way as at grant time). Returns the removed entry,
/// or `None` when nothing matched (nothing is saved in that case).
pub fn revoke_from(
    config_path: &Path,
    path_or_sha: &str,
) -> Result<Option<TrustedWorkspace>, std::io::Error> {
    let looks_like_sha =
        path_or_sha.len() == 64 && path_or_sha.chars().all(|c| c.is_ascii_hexdigit());
    let target_sha = if looks_like_sha {
        Some(path_or_sha.to_string())
    } else {
        Some(path_sha256(&canonicalize(Path::new(path_or_sha))))
    };
    let mut cfg = crate::config::load_config_from(config_path);
    let Some(sha) = target_sha else {
        return Ok(None);
    };
    match cfg
        .trust_gate
        .trusted_workspaces
        .iter()
        .position(|e| e.path_sha256 == sha)
    {
        Some(idx) => {
            let removed = cfg.trust_gate.trusted_workspaces.remove(idx);
            crate::config::save_config_to(&cfg, config_path)?;
            Ok(Some(removed))
        }
        None => Ok(None),
    }
}

/// Startup/allow decision produced by [`gate`]. `Block` carries the full
/// fail-closed message (reason + remediation) ready to print or send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateOutcome {
    /// Gate disabled (shadow mode): never blocks. `detected_untrusted` only
    /// decides whether the caller records the audit event.
    ShadowPass { detected_untrusted: bool },
    Allow {
        scope: TrustScope,
        /// True for the one-shot `KERVAN_TRUST_WORKSPACE=1` grant: trusted
        /// for this process only, never persisted.
        one_shot: bool,
    },
    /// Enforcement on, workspace untrusted, an interactive operator is
    /// available — the caller shows the trust card.
    NeedsPrompt {
        reason: UntrustReason,
        canonical_path: String,
    },
    /// Enforcement on, workspace untrusted, nobody can answer: refuse.
    Block { message: String },
}

/// Decision policy for one workspace path. Pure: TTY availability and the
/// env one-shot are passed in by the caller so every branch is testable.
pub fn gate(
    cfg: &TrustGateConfig,
    cwd: &Path,
    env_one_shot: bool,
    interactive: bool,
) -> GateOutcome {
    if !cfg.enabled {
        let detected_untrusted = matches!(
            lookup(&cfg.trusted_workspaces, cwd),
            TrustDecision::Untrusted { .. }
        );
        return GateOutcome::ShadowPass { detected_untrusted };
    }
    match lookup(&cfg.trusted_workspaces, cwd) {
        TrustDecision::Trusted { scope } => GateOutcome::Allow {
            scope,
            one_shot: false,
        },
        TrustDecision::Untrusted { reason } => {
            if env_one_shot {
                // Explicit operator intent for THIS invocation only — never
                // persisted, never inferred.
                return GateOutcome::Allow {
                    scope: TrustScope::Full,
                    one_shot: true,
                };
            }
            let canonical_path = canonicalize(cwd).to_string_lossy().into_owned();
            if interactive {
                GateOutcome::NeedsPrompt {
                    reason,
                    canonical_path,
                }
            } else {
                GateOutcome::Block {
                    message: block_message(&reason, &canonical_path),
                }
            }
        }
    }
}

/// Fail-closed refusal text: names the workspace, the reason, and the two
/// remediation paths (persistent grant, or one-shot env for this run only).
pub fn block_message(reason: &UntrustReason, canonical_path: &str) -> String {
    let why = match reason {
        UntrustReason::New => "no trust entry for this workspace".to_string(),
        UntrustReason::RemoteChanged { expected, actual } => format!(
            "git remote changed (recorded: {expected}, current: {})",
            actual.as_deref().unwrap_or("(none)")
        ),
        UntrustReason::Moved { previous_path } => {
            format!("workspace moved (previously trusted at {previous_path})")
        }
        UntrustReason::ModelVersion { entry_version } => format!(
            "trust entry format changed (entry v{entry_version}, current v{TRUST_MODEL_VERSION})"
        ),
    };
    format!(
        "workspace trust gate: refusing to run in '{canonical_path}' ({why}).\n\
         Remediation:\n\
         \x20 kervan trust add '{canonical_path}'            # grant persistently\n\
         \x20 KERVAN_TRUST_WORKSPACE=1 <launch command>     # one-shot trust for this run only"
    )
}

/// Interactive trust card copy. The safe option is the default: Enter, EOF
/// and unknown input all mean "exit".
pub const TRUST_CARD_INTRO: &str =
    "Kervan can read and write files in this folder, run commands, access the network, and start agent teams.";
pub const TRUST_CARD_CHOICES: &str =
    "  [1] Full trust   [2] Read-only trust   [3] Exit   (default: 3)";

/// Map a trust-card answer to a scope. `None` = do not trust (exit).
pub fn parse_trust_choice(input: &str) -> Option<TrustScope> {
    match input.trim() {
        "1" => Some(TrustScope::Full),
        "2" => Some(TrustScope::ReadOnly),
        _ => None,
    }
}

/// Emit a feed event through the explicit feed when the caller has one (bin
/// tests), else through the process-global feed (daemon/CLI runtime, a no-op
/// until the bootstrap installs it — keeping library tests hermetic).
pub fn emit_to(feed: Option<&EventsFeed>, event: FeedEvent) {
    match feed {
        Some(f) => f.emit(event),
        None => emit_global(event),
    }
}

/// `trust.granted` audit record for a newly created registry entry (or an
/// unpersisted one-shot grant).
pub fn granted_event(entry: &TrustedWorkspace, one_shot: bool) -> FeedEvent {
    let mut event = FeedEvent::new(EventKind::TrustGranted)
        .correlation_id(entry.path_sha256.clone())
        .extra("canonical_path", serde_json::json!(entry.canonical_path))
        .extra("scope", serde_json::json!(entry.scope))
        .extra("via", serde_json::json!(entry.via));
    if one_shot {
        event = event.extra("one_shot", serde_json::json!(true));
    }
    event
}

/// `trust.revoked` audit record.
pub fn revoked_event(entry: &TrustedWorkspace) -> FeedEvent {
    FeedEvent::new(EventKind::TrustRevoked)
        .correlation_id(entry.path_sha256.clone())
        .extra("canonical_path", serde_json::json!(entry.canonical_path))
}

/// `trust.prompted` audit record: the interactive card was shown.
pub fn prompted_event(canonical_path: &str, path_sha: &str) -> FeedEvent {
    FeedEvent::new(EventKind::TrustPrompted)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
}

/// `trust.blocked` audit record: fail-closed refusal (headless) or an
/// operator exit choice on the card.
pub fn blocked_event(canonical_path: &str, path_sha: &str, reason: &str) -> FeedEvent {
    FeedEvent::new(EventKind::TrustBlocked)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
        .extra("reason", serde_json::json!(reason))
}

/// Shadow-mode informational record: the gate is off but an untrusted
/// workspace was seen. Audit only — behavior is unchanged.
pub fn untrusted_detected_event(canonical_path: &str, path_sha: &str) -> FeedEvent {
    FeedEvent::new(EventKind::UntrustedWorkspaceDetected)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{load_config_from, save_config_to};
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;

    fn canon(p: &Path) -> PathBuf {
        std::fs::canonicalize(p).unwrap()
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git available in test environment");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn repo_with_remote(dir: &Path, url: &str) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init"]);
        git(dir, &["remote", "add", "origin", url]);
    }

    #[test]
    fn canonicalize_binds_git_toplevel() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("sub").join("deep")).unwrap();

        // Subdir sessions resolve to the same trust anchor as the root.
        assert_eq!(canonicalize(&repo.join("sub").join("deep")), canon(&repo));
        assert_eq!(canonicalize(&repo), canon(&repo));

        // Outside any repo the resolved path itself is the anchor.
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(canonicalize(&plain), canon(&plain));
    }

    #[test]
    fn canonicalize_resolves_symlinks_before_binding() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(repo.join("sub"), tmp.path().join("link")).unwrap();

        #[cfg(unix)]
        assert_eq!(canonicalize(&tmp.path().join("link")), canon(&repo));
    }

    #[test]
    fn canonicalize_handles_not_yet_created_workspace() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join("base")).unwrap();
        let fresh = tmp.path().join("base").join("fresh").join("deep");
        assert_eq!(
            canonicalize(&fresh),
            canon(&tmp.path().join("base")).join("fresh").join("deep")
        );
    }

    #[test]
    fn path_sha256_is_stable_and_distinct() {
        let a = Path::new("/tmp/kervan-trust-demo");
        assert_eq!(path_sha256(a), path_sha256(a));
        assert_ne!(path_sha256(a), path_sha256(Path::new("/tmp/other")));
        assert_eq!(path_sha256(a).len(), 64);
    }

    #[test]
    fn detect_git_remote_none_outside_repo() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert_eq!(detect_git_remote(tmp.path()), None);
    }

    #[test]
    fn grant_lookup_revoke_round_trip_through_config() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let entry = build_entry(&ws, TrustScope::ReadOnly, TrustGrantVia::Cli);
        upsert_entry_to(&cfg_path, entry.clone()).unwrap();

        let cfg = load_config_from(&cfg_path);
        assert_eq!(
            lookup(&cfg.trust_gate.trusted_workspaces, &ws),
            TrustDecision::Trusted {
                scope: TrustScope::ReadOnly
            }
        );

        // Re-grant upserts instead of duplicating.
        let widened = build_entry(&ws, TrustScope::Full, TrustGrantVia::Cli);
        upsert_entry_to(&cfg_path, widened).unwrap();
        let cfg = load_config_from(&cfg_path);
        assert_eq!(cfg.trust_gate.trusted_workspaces.len(), 1);

        // Revoke by path.
        let removed = revoke_from(&cfg_path, ws.to_str().unwrap())
            .unwrap()
            .expect("removed by path");
        assert_eq!(removed.path_sha256, entry.path_sha256);
        let cfg = load_config_from(&cfg_path);
        assert_eq!(
            lookup(&cfg.trust_gate.trusted_workspaces, &ws),
            TrustDecision::Untrusted {
                reason: UntrustReason::New
            }
        );
    }

    #[test]
    fn remote_change_invalidates_trust() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        repo_with_remote(&ws, "https://example.com/acme.git");

        let entry = build_entry(&ws, TrustScope::Full, TrustGrantVia::Cli);
        assert_eq!(
            entry.git_remote.as_deref(),
            Some("https://example.com/acme.git")
        );

        git(
            &ws,
            &[
                "remote",
                "set-url",
                "origin",
                "https://example.com/other.git",
            ],
        );
        assert_eq!(
            lookup(std::slice::from_ref(&entry), &ws),
            TrustDecision::Untrusted {
                reason: UntrustReason::RemoteChanged {
                    expected: "https://example.com/acme.git".into(),
                    actual: Some("https://example.com/other.git".into()),
                }
            }
        );
    }

    #[test]
    fn moved_repo_detected_by_recorded_remote() {
        let tmp = tempfile::TempDir::new().unwrap();
        let old = tmp.path().join("old-home");
        let new = tmp.path().join("new-home");
        repo_with_remote(&old, "https://example.com/acme.git");
        repo_with_remote(&new, "https://example.com/acme.git");

        let entry = build_entry(&old, TrustScope::Full, TrustGrantVia::Cli);
        assert_eq!(
            lookup(std::slice::from_ref(&entry), &new),
            TrustDecision::Untrusted {
                reason: UntrustReason::Moved {
                    previous_path: entry.canonical_path.clone(),
                }
            }
        );
        // The recorded path itself stays trusted.
        assert_eq!(
            lookup(std::slice::from_ref(&entry), &old),
            TrustDecision::Trusted {
                scope: TrustScope::Full
            }
        );
    }

    #[test]
    fn model_version_bump_invalidates_entry() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut entry = build_entry(&ws, TrustScope::Full, TrustGrantVia::Cli);
        entry.trust_model_version = TRUST_MODEL_VERSION - 1;
        assert_eq!(
            lookup(std::slice::from_ref(&entry), &ws),
            TrustDecision::Untrusted {
                reason: UntrustReason::ModelVersion {
                    entry_version: TRUST_MODEL_VERSION - 1,
                }
            }
        );
    }

    #[test]
    fn shadow_mode_never_blocks_and_mutates_nothing() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let disabled = TrustGateConfig::default();
        assert!(!disabled.enabled);
        assert_eq!(
            gate(&disabled, &ws, false, true),
            GateOutcome::ShadowPass {
                detected_untrusted: true
            }
        );

        // Even a registry hit stays pass-through in shadow mode.
        let entry = build_entry(&ws, TrustScope::ReadOnly, TrustGrantVia::Config);
        let cfg = TrustGateConfig {
            enabled: false,
            trusted_workspaces: vec![entry],
        };
        assert_eq!(
            gate(&cfg, &ws, false, true),
            GateOutcome::ShadowPass {
                detected_untrusted: false
            }
        );
    }

    #[test]
    fn headless_fail_closed_carries_remediation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let enabled = TrustGateConfig {
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        let outcome = gate(&enabled, &ws, false, false);
        let GateOutcome::Block { message } = outcome else {
            panic!("headless untrusted must fail closed, got {outcome:?}");
        };
        assert!(message.contains("kervan trust add"), "{message}");
        assert!(message.contains("KERVAN_TRUST_WORKSPACE=1"), "{message}");
        assert!(
            message.contains(canon(&ws).to_string_lossy().as_ref()),
            "{message}"
        );
    }

    #[test]
    fn env_one_shot_allows_without_persistence() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let enabled = TrustGateConfig {
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        assert_eq!(
            gate(&enabled, &ws, true, false),
            GateOutcome::Allow {
                scope: TrustScope::Full,
                one_shot: true
            }
        );
    }

    #[test]
    fn interactive_ready_yields_prompt_with_canonical_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        let enabled = TrustGateConfig {
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        let GateOutcome::NeedsPrompt { canonical_path, .. } = gate(&enabled, &ws, false, true)
        else {
            panic!("expected NeedsPrompt");
        };
        assert_eq!(Path::new(&canonical_path), canon(&ws));
    }

    #[test]
    fn parse_trust_choice_defaults_to_exit() {
        assert_eq!(parse_trust_choice("1"), Some(TrustScope::Full));
        assert_eq!(parse_trust_choice(" 2\n"), Some(TrustScope::ReadOnly));
        // Safe default: Enter, EOF, "3", and anything unknown all exit.
        assert_eq!(parse_trust_choice(""), None);
        assert_eq!(parse_trust_choice("3"), None);
        assert_eq!(parse_trust_choice("yes"), None);
        assert_eq!(parse_trust_choice("  "), None);
    }

    #[test]
    fn scope_seed_reaches_permission_bridge() {
        let allow = GateOutcome::Allow {
            scope: TrustScope::ReadOnly,
            one_shot: false,
        };
        assert_eq!(
            seed_scope(&allow),
            TrustScopeStatus::Trusted(TrustScope::ReadOnly)
        );
        assert_eq!(
            seed_scope(&GateOutcome::ShadowPass {
                detected_untrusted: true
            }),
            TrustScopeStatus::Unchecked
        );

        // The seeded value is carried on a real permission bridge, which is
        // what permission resolution reads (Phase 2 enforcement hook).
        let bridge = crate::permissions::PermissionBridge {
            manager: Arc::new(tokio::sync::RwLock::new(
                crate::permissions::manager::PermissionManager::default(),
            )),
            gate: crate::permissions::gate::PermissionGate::new(),
            granted_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
            granted_write_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
            interactive: false,
            trust_scope: seed_scope(&allow),
        };
        assert_eq!(
            bridge.trust_scope,
            TrustScopeStatus::Trusted(TrustScope::ReadOnly)
        );
    }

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
    fn trust_feed_events_carry_kind_and_registry_key() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let entry = build_entry(&ws, TrustScope::Full, TrustGrantVia::Env);
        let sha = entry.path_sha256.clone();

        assert_eq!(granted_event(&entry, false).kind, EventKind::TrustGranted);
        assert_eq!(revoked_event(&entry).kind, EventKind::TrustRevoked);
        assert_eq!(
            prompted_event(&entry.canonical_path, &sha).kind,
            EventKind::TrustPrompted
        );
        assert_eq!(
            blocked_event(&entry.canonical_path, &sha, "headless").kind,
            EventKind::TrustBlocked
        );
        assert_eq!(
            untrusted_detected_event(&entry.canonical_path, &sha).kind,
            EventKind::UntrustedWorkspaceDetected
        );
        assert_eq!(
            granted_event(&entry, false).correlation_id.as_deref(),
            Some(sha.as_str())
        );
    }

    #[test]
    fn emit_to_explicit_feed_writes_records() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = EventsFeed::open_in(tmp.path().to_path_buf()).unwrap();
        emit_to(Some(&feed), untrusted_detected_event("/ws", "abc"));
        emit_to(
            Some(&feed),
            granted_event(
                &build_entry(Path::new("/ws"), TrustScope::Full, TrustGrantVia::Cli),
                true,
            ),
        );
        let content =
            std::fs::read_to_string(tmp.path().join("live.jsonl")).expect("feed file written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "{content}");
        assert!(
            lines[0].contains("\"kind\":\"untrustedWorkspaceDetected\""),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("\"kind\":\"trust.granted\""),
            "{}",
            lines[1]
        );
        assert!(lines[1].contains("\"one_shot\":true"), "{}", lines[1]);
    }
}
