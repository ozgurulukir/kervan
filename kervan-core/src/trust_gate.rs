//! Workspace trust gate — bin-side wrappers over the lib decision core
//! (`kervan_core::engine::trust`).
//!
//! [`enforce_workspace_trust`] gates the daemon's own workspace at startup
//! (shadow-mode audit, env one-shot, interactive TTY card, fail-closed);
//! [`gate_client_workspace`] gates client-supplied cwds per connection and
//! returns the structured [`ClientTrustVerdict`] a gateway needs to refuse
//! with remediation.
//!
//! This module intentionally exceeds the 300-line guideline: the gate and
//! its hermetic regression suite are one cohesive unit (tests at the end,
//! per repo convention) — splitting them would separate the gate from the
//! only executable specification of its five outcomes.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use config::KervanConfig;
use kervan_core::{config, engine};

use crate::startup::CliOptions;

// ═══════════════════════════════════════════════════════════════
// Workspace Trust Gate (Phase 1: shadow mode) — see engine::trust.
// ═══════════════════════════════════════════════════════════════

/// Daemon-startup trust gate for the daemon's own workspace (`opts.cwd_str`).
/// Runs after config load, before any session or engine exists.
///
/// - Shadow (`enabled=false`, the default): an untrusted workspace only
///   leaves a `workspace.untrusted` audit record on the fleet event feed;
///   behavior is unchanged, the return is always `Ok`, and nothing prints —
///   an empty default registry would otherwise warn on every startup.
/// - Enabled + trusted: pass; the per-connection gate seeds the scope.
/// - Enabled + untrusted + `KERVAN_TRUST_WORKSPACE=1`: one-shot full-trust
///   grant for this process, never persisted.
/// - Enabled + untrusted + interactive TTY: show the trust card; a grant is
///   persisted to the global config with `via="interactive"`.
/// - Enabled + untrusted + non-interactive: FAIL CLOSED with remediation.
///
/// `feed` is `None` in production (this gate runs before the bootstrap's own
/// feed install, so the function installs the global feed itself) and an
/// explicit feed in tests.
pub fn enforce_workspace_trust(
    opts: &CliOptions,
    kervan_config: &KervanConfig,
    feed: Option<&kervan_core::mesh::events_feed::EventsFeed>,
) -> Result<(), String> {
    use engine::trust::{self, GateOutcome};
    // This gate runs before the bootstrap's own feed install (it sits in
    // load_config_and_api_client, later in main) — install it here so the
    // first trust record is never silently dropped. First install wins.
    if feed.is_none() {
        kervan_core::mesh::events_feed::init_global_default();
    }
    let cwd = Path::new(&opts.cwd_str);
    let env_one_shot = std::env::var("KERVAN_TRUST_WORKSPACE").ok().as_deref() == Some("1");
    // Only a foreground daemon with a human on the terminal can answer the
    // card; `--daemon` is headless by definition.
    let interactive = !opts.is_daemon && std::io::stdin().is_terminal();
    let outcome = trust::gate(&kervan_config.trust_gate, cwd, env_one_shot, interactive);
    match outcome {
        GateOutcome::ShadowPass { detected_untrusted } => {
            if detected_untrusted {
                let canonical = trust::canonicalize(cwd);
                trust::emit_to(
                    feed,
                    trust::workspace_untrusted_event(
                        &canonical.to_string_lossy(),
                        &trust::path_sha256(&canonical),
                    ),
                );
            }
            Ok(())
        }
        GateOutcome::Allow {
            scope,
            one_shot: true,
        } => {
            let canonical = trust::canonicalize(cwd);
            let entry = trust::build_entry(cwd, scope, trust::TrustGrantVia::Env);
            trust::emit_to(feed, trust::granted_event(&entry, true));
            kervan_core::log_lifecycle!(
                info,
                "[trust] one-shot env grant for '{}' (scope={scope:?}, not persisted)",
                trust::sanitize_display(&canonical.to_string_lossy())
            );
            Ok(())
        }
        GateOutcome::Allow { scope, .. } => {
            kervan_core::log_lifecycle!(info, "[trust] workspace trusted (scope={scope:?})");
            Ok(())
        }
        GateOutcome::NeedsPrompt { canonical_path, .. } => {
            let sha = trust::path_sha256(Path::new(&canonical_path));
            trust::emit_to(feed, trust::prompted_event(&canonical_path, &sha));
            println!("╭─ Workspace trust ────────────────────────────────");
            println!("│ {}", trust::TRUST_CARD_INTRO);
            println!("│ Folder: {}", trust::sanitize_display(&canonical_path));
            println!("│ {}", trust::TRUST_CARD_CHOICES);
            println!("╰──────────────────────────────────────────────────");
            let mut answer = String::new();
            if std::io::stdin().read_line(&mut answer).is_err() {
                answer.clear();
            }
            match trust::parse_trust_choice(&answer) {
                Some(scope) => {
                    let entry = trust::build_entry(
                        Path::new(&canonical_path),
                        scope,
                        trust::TrustGrantVia::Interactive,
                    );
                    let cfg_path = config::config_path();
                    trust::upsert_entry_to(&cfg_path, entry.clone()).map_err(|e| {
                        format!("workspace trust gate: failed to persist grant: {e}")
                    })?;
                    trust::emit_to(feed, trust::granted_event(&entry, false));
                    kervan_core::log_lifecycle!(
                        info,
                        "[trust] granted {scope:?} trust to '{}' (persisted)",
                        trust::sanitize_display(&canonical_path)
                    );
                    Ok(())
                }
                None => {
                    trust::emit_to(
                        feed,
                        trust::blocked_event(&canonical_path, &sha, "operator-exit"),
                    );
                    Err(format!(
                        "workspace trust gate: '{}' left untrusted — exiting.\n\
                         Remediation: kervan trust add '{}'",
                        trust::sanitize_display(&canonical_path),
                        trust::sanitize_display(&canonical_path)
                    ))
                }
            }
        }
        GateOutcome::Block { message } => {
            let canonical = trust::canonicalize(cwd);
            trust::emit_to(
                feed,
                trust::blocked_event(
                    &canonical.to_string_lossy(),
                    &trust::path_sha256(&canonical),
                    "headless",
                ),
            );
            Err(message)
        }
    }
}

/// Per-connection trust verdict for a client-supplied workspace (CLI/TUI/
/// gateway session start). Shadow mode records and proceeds; enforced mode
/// refuses untrusted workspaces fail-closed — a daemon has no TTY to prompt
/// on. The daemon-internal `home` session is exempt (caller side).
///
/// Phase 2: when blocked, the verdict also carries the structured fields a
/// gateway surface needs to distinguish `workspace_untrusted` from any other
/// refusal and to render remediation (canonical path, registry key, reason)
/// without parsing the human message.
pub struct ClientTrustVerdict {
    /// Scope seed for the session's permission bridge; `Unchecked` in shadow
    /// mode (zero behavior delta) and for internal sessions.
    pub scope: engine::trust::TrustScopeStatus,
    /// Fail-closed refusal message when the gate is enabled and the
    /// workspace is untrusted. The caller sends it as the initialize error.
    pub blocked: Option<String>,
    /// Canonical (git-toplevel-resolved) workspace path, present whenever
    /// the gate evaluated the workspace — on pass too (issue #417: the
    /// approved object is the canonical path, so the verdict that seeds the
    /// session names it, letting callers bind the session cwd to what the
    /// operator actually approved instead of the raw client-supplied value).
    /// `None` only when the gate never evaluated the path.
    pub canonical_path: Option<String>,
    /// SHA-256 registry key of the canonical workspace path (matches
    /// `trust.list` entries), present whenever the gate evaluated the
    /// workspace (pass or block) so audits line up with the registry.
    pub path_sha256: Option<String>,
    /// Machine-readable untrust reason (`new`, `remote_changed`, `moved`,
    /// `model_version`), present only when blocked.
    pub reason: Option<&'static str>,
}

impl ClientTrustVerdict {
    /// Pass verdict (shadow pass or trusted allow). Carries the canonical
    /// path and its registry key so the session can bind its cwd to the
    /// exact object the gate approved (issue #417, P3 defence-in-depth).
    fn pass(scope: engine::trust::TrustScopeStatus, cwd: &Path) -> Self {
        let canonical = engine::trust::canonicalize(cwd);
        Self {
            scope,
            blocked: None,
            canonical_path: Some(canonical.to_string_lossy().into_owned()),
            path_sha256: Some(engine::trust::path_sha256(&canonical)),
            reason: None,
        }
    }

    /// Structured JSON-RPC error `data` for the fail-closed refusal: a
    /// stable machine-readable envelope (code + verdict fields + a short
    /// remediation hint), consistent with the daemon-startup gate's
    /// `block_message`. `None` when the connection was not blocked.
    pub fn error_data(&self) -> Option<serde_json::Value> {
        self.blocked.as_ref()?;
        Some(serde_json::json!({
            "code": "workspace_untrusted",
            "canonical_path": self.canonical_path,
            "path_sha256": self.path_sha256,
            "reason": self.reason,
            "remediation": "in the refused workspace run `kervan trust add '<path>' [--scope full]`, then `kervan config reload` — both are workspace-independent and are not gated, and the reload makes a running daemon see the entry without a restart",
        }))
    }
}

pub fn gate_client_workspace(
    trust_gate: &engine::trust::TrustGateConfig,
    cwd: &Path,
) -> ClientTrustVerdict {
    use engine::trust::{self, GateOutcome};
    // A daemon-side session has no interactive operator; the env one-shot
    // does not apply to client-supplied cwds (it would be daemon-wide, not
    // per-invocation).
    match trust::gate(trust_gate, cwd, false, false) {
        GateOutcome::ShadowPass { detected_untrusted } => {
            if detected_untrusted {
                let canonical = trust::canonicalize(cwd);
                engine::trust::emit_to(
                    None,
                    trust::workspace_untrusted_event(
                        &canonical.to_string_lossy(),
                        &trust::path_sha256(&canonical),
                    ),
                );
            }
            ClientTrustVerdict::pass(engine::trust::TrustScopeStatus::Unchecked, cwd)
        }
        GateOutcome::Allow { scope, .. } => {
            ClientTrustVerdict::pass(engine::trust::TrustScopeStatus::Trusted(scope), cwd)
        }
        GateOutcome::NeedsPrompt {
            reason,
            canonical_path,
        } => {
            // Not reachable (interactive=false), but fail closed regardless,
            // carrying the real reason rather than a fabricated one.
            blocked_verdict(&reason, &canonical_path)
        }
        GateOutcome::Block { message } => {
            let canonical = trust::canonicalize(cwd);
            engine::trust::emit_to(
                None,
                trust::blocked_event(
                    &canonical.to_string_lossy(),
                    &trust::path_sha256(&canonical),
                    "headless",
                ),
            );
            // Re-derive the reason from the decision so the structured
            // fields match the message instead of guessing from it.
            let reason = match trust::lookup(&trust_gate.trusted_workspaces, cwd) {
                engine::trust::TrustDecision::Untrusted { reason } => untrust_reason_tag(&reason),
                engine::trust::TrustDecision::Trusted { .. } => "new",
            };
            ClientTrustVerdict {
                scope: engine::trust::TrustScopeStatus::Unchecked,
                blocked: Some(message),
                canonical_path: Some(canonical.to_string_lossy().into_owned()),
                path_sha256: Some(trust::path_sha256(&canonical)),
                reason: Some(reason),
            }
        }
    }
}

/// A workspace that passed [`gate_client_workspace`], with the canonical path
/// the gate actually resolved.
pub struct CheckedWorkspace {
    pub scope: engine::trust::TrustScopeStatus,
    pub path: PathBuf,
}

/// Fail-closed client-workspace gate for one operation.
///
/// The daemon-owned home workspace is exempt. Everything else goes through
/// [`gate_client_workspace`]; a refusal returns the same message (plus the
/// stable `[trust-deny]` sentinel) the IPC layer has always sent, and **no
/// caller may write durable state before this returns `Ok`** (#867).
pub fn check_client_workspace(
    trust_gate: &engine::trust::TrustGateConfig,
    cwd: &Path,
    is_home: bool,
) -> Result<CheckedWorkspace, String> {
    if is_home {
        return Ok(CheckedWorkspace {
            scope: engine::trust::TrustScopeStatus::Unchecked,
            path: cwd.to_path_buf(),
        });
    }
    let verdict = gate_client_workspace(trust_gate, cwd);
    if let Some(ref message) = verdict.blocked {
        let data = verdict
            .error_data()
            .unwrap_or_else(|| serde_json::json!({}));
        return Err(format!(
            "{message}\n[trust-deny] {data}",
            data = serde_json::to_string(&data).unwrap_or_default()
        ));
    }
    Ok(CheckedWorkspace {
        scope: verdict.scope,
        path: verdict
            .canonical_path
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.to_path_buf()),
    })
}

/// Tag an [`engine::trust::UntrustReason`] with the stable machine-readable
/// string used in structured deny payloads.
fn untrust_reason_tag(reason: &engine::trust::UntrustReason) -> &'static str {
    match reason {
        engine::trust::UntrustReason::New => "new",
        engine::trust::UntrustReason::RemoteChanged { .. } => "remote_changed",
        engine::trust::UntrustReason::Moved { .. } => "moved",
        engine::trust::UntrustReason::ModelVersion { .. } => "model_version",
    }
}

/// Build the blocked verdict for an untrusted workspace, carrying the
/// structured fields alongside the fail-closed message.
fn blocked_verdict(
    reason: &engine::trust::UntrustReason,
    canonical_path: &str,
) -> ClientTrustVerdict {
    let canonical = Path::new(canonical_path);
    let message = engine::trust::block_message(reason, canonical_path);
    ClientTrustVerdict {
        scope: engine::trust::TrustScopeStatus::Unchecked,
        blocked: Some(message),
        canonical_path: Some(canonical_path.to_string()),
        path_sha256: Some(engine::trust::path_sha256(canonical)),
        reason: Some(untrust_reason_tag(reason)),
    }
}

#[cfg(test)]
mod trust_gate_tests {
    use super::*;
    use engine::trust::{TrustGateConfig, TrustGrantVia, TrustScope};
    use kervan_core::mesh::events_feed::EventsFeed;
    use std::path::Path;

    /// `is_daemon: true` keeps every path deterministic: the interactive
    /// stdin branch (TTY card) can never trigger under `cargo test`.
    fn opts(cwd: &Path) -> CliOptions {
        CliOptions {
            is_daemon: true,
            cwd_str: cwd.to_string_lossy().to_string(),
            cli_resume_session_id: None,
            cli_thinking_config: engine::query_engine::ThinkingConfig::Disabled,
            sandbox_config: None,
            config_path: None,
            cli_model: None,
            cli_profile: None,
        }
    }

    fn feed_lines(dir: &Path) -> Vec<String> {
        match std::fs::read_to_string(dir.join("live.jsonl")) {
            Ok(content) => content.lines().map(String::from).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn opened_feed(tmp: &tempfile::TempDir) -> EventsFeed {
        EventsFeed::open_in(tmp.path().join("events").to_path_buf()).unwrap()
    }

    #[test]
    fn shadow_startup_records_audit_and_proceeds() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let cfg = KervanConfig::default();
        assert!(!cfg.trust_gate.enabled);

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        assert!(result.is_ok(), "shadow mode must never block: {result:?}");

        let lines = feed_lines(&tmp.path().join("events"));
        assert_eq!(lines.len(), 1, "exactly one audit record: {lines:?}");
        assert!(
            lines[0].contains("\"kind\":\"workspace.untrusted\""),
            "{lines:?}"
        );
        // Parse instead of raw-string `contains`: JSON escapes every `\` in
        // a Windows path, so the raw line can never contain-match the plain
        // spelling. The record must name the CANONICAL workspace.
        let record: serde_json::Value =
            serde_json::from_str(&lines[0]).expect("audit record is valid JSON");
        assert_eq!(
            record["canonical_path"],
            serde_json::json!(engine::trust::canonicalize(tmp.path()).to_string_lossy()),
            "record names the workspace: {lines:?}"
        );
    }

    #[test]
    fn shadow_startup_trusted_workspace_writes_no_record() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let mut cfg = KervanConfig::default();
        let entry = engine::trust::build_entry(tmp.path(), TrustScope::Full, TrustGrantVia::Config);
        cfg.trust_gate.trusted_workspaces.push(entry);

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        assert!(result.is_ok());
        assert!(
            feed_lines(&tmp.path().join("events")).is_empty(),
            "a trusted workspace in shadow mode is silent"
        );
    }

    #[test]
    fn enabled_headless_startup_fails_closed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                allow_skill_scripts: false,
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        let message = result.expect_err("headless untrusted must fail closed");
        assert!(message.contains("kervan trust add"), "{message}");
        assert!(message.contains("KERVAN_TRUST_WORKSPACE=1"), "{message}");

        let lines = feed_lines(&tmp.path().join("events"));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("\"kind\":\"trust.blocked\"")),
            "{lines:?}"
        );
    }

    #[test]
    fn client_gate_shadow_never_blocks() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KervanConfig::default();
        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_none(), "shadow mode never refuses");
        assert_eq!(
            verdict.scope,
            engine::trust::TrustScopeStatus::Unchecked,
            "shadow mode seeds nothing (zero behavior delta)"
        );
        // Shadow pass carries no structured deny payload...
        assert!(verdict.error_data().is_none());
        // ...but it DOES name the canonical workspace it evaluated
        // (issue #417: the approved object is the canonical path, so the
        // verdict carries it for the session-cwd binding and audits).
        let canonical = verdict
            .canonical_path
            .as_deref()
            .expect("pass verdict names the canonical workspace");
        assert_eq!(
            Path::new(canonical),
            engine::trust::canonicalize(tmp.path())
        );
        assert_eq!(verdict.path_sha256.as_deref().map(str::len), Some(64));
        assert!(verdict.reason.is_none(), "a pass has no untrust reason");
    }

    #[test]
    fn client_gate_structured_deny_carries_verdict_fields() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                allow_skill_scripts: false,
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_some(), "enforced+untrusted refuses");
        let canonical = verdict
            .canonical_path
            .as_deref()
            .expect("deny names the canonical workspace");
        assert_eq!(
            Path::new(canonical),
            engine::trust::canonicalize(tmp.path())
        );
        let sha = verdict
            .path_sha256
            .as_deref()
            .expect("deny carries the registry key");
        assert_eq!(sha.len(), 64, "sha256 is the 64-hex registry key: {sha}");
        assert_eq!(verdict.reason, Some("new"));

        let data = verdict.error_data().expect("structured payload present");
        assert_eq!(data["code"], "workspace_untrusted");
        assert_eq!(data["canonical_path"], canonical);
        assert_eq!(data["path_sha256"], sha);
        assert_eq!(data["reason"], "new");
        let remediation = data["remediation"].as_str().unwrap();
        assert!(
            remediation.contains("kervan trust add")
                && remediation.contains("kervan config reload"),
            "remediation names both paths: {remediation}"
        );
        assert!(
            !remediation.contains("(or restart)"),
            "reload works in an untrusted workspace (#370), so it is not a fallback: {remediation}"
        );
    }

    #[test]
    fn client_gate_enabled_refuses_untrusted_and_seeds_trusted() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                allow_skill_scripts: false,
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        let blocked = verdict.blocked.expect("untrusted refused in enforced mode");
        assert!(blocked.contains("kervan trust add"), "{blocked}");

        // A trusted workspace passes and seeds its scope onto the bridge.
        let entry =
            engine::trust::build_entry(tmp.path(), TrustScope::ReadOnly, TrustGrantVia::Cli);
        let entry_sha = entry.path_sha256.clone();
        cfg.trust_gate.trusted_workspaces.push(entry);
        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_none());
        assert_eq!(
            verdict.scope,
            engine::trust::TrustScopeStatus::Trusted(TrustScope::ReadOnly)
        );
        // The pass verdict names the canonical workspace it approved
        // (issue #417) so callers can bind the session cwd to it.
        let canonical = verdict
            .canonical_path
            .as_deref()
            .expect("trusted pass carries the canonical path");
        assert_eq!(
            Path::new(canonical),
            engine::trust::canonicalize(tmp.path())
        );
        assert_eq!(verdict.path_sha256, Some(entry_sha));
    }
}
