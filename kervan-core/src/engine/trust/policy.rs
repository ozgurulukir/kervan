// Gate policy for the workspace trust gate: a pure decision function plus
// the interactive card. TTY availability and the env one-shot are passed in
// by the caller so every branch is testable. Display surfaces sanitize
// control bytes so a crafted directory name cannot redraw the operator's
// terminal at the moment of a grant decision.

use super::registry::{canonicalize, lookup};
use super::{TrustDecision, TrustGateConfig, TrustScope, UntrustReason};
use std::path::Path;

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

/// Fail-closed refusal text: names the workspace, the reason, and the
/// remediation sequence an operator can actually run *inside the refused
/// workspace* — `kervan trust add '<path>'` then `kervan config reload`, both
/// workspace-independent commands (see `crate::recovery` for the daemon-side
/// half that lets `config reload` in without a session, #370). The env one-shot
/// is named only for what it is: a daemon-startup grant, never a CLI switch.
pub fn block_message(reason: &UntrustReason, canonical_path: &str) -> String {
    let canonical_path = sanitize_display(canonical_path);
    let why = match reason {
        UntrustReason::New => "no trust entry for this workspace".to_string(),
        UntrustReason::RemoteChanged { expected, actual } => format!(
            "git remote changed (recorded: {}, current: {})",
            sanitize_display(expected),
            actual
                .as_deref()
                .map(sanitize_display)
                .unwrap_or_else(|| "(none)".to_string())
        ),
        UntrustReason::Moved { previous_path } => format!(
            "workspace moved (previously trusted at {})",
            sanitize_display(previous_path)
        ),
        UntrustReason::ModelVersion { entry_version } => format!(
            "trust entry format changed (entry v{entry_version}, current v{})",
            super::TRUST_MODEL_VERSION
        ),
    };
    format!(
        "workspace trust gate: refusing to run in '{canonical_path}' ({why}).\n\
         Remediation (both commands work in this workspace; neither is gated):\n\
         \x20 1. kervan trust add '{canonical_path}'    # persistent grant (add --scope read-only for least privilege)\n\
         \x20 2. kervan config reload                   # a running daemon now sees the entry; no restart needed\n\
         \x20 Still refused? `kervan trust list` shows the registry and `kervan doctor` checks the daemon.\n\
         \x20 KERVAN_TRUST_WORKSPACE=1 is a daemon-startup one-shot only; it does NOT affect CLI invocations."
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

/// Render a path for terminal display with C0/C1 control bytes replaced, so
/// escape sequences in a directory name cannot rewrite the trust card or the
/// fail-closed message.
pub fn sanitize_display(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let code = c as u32;
            let control = code < 0x20 || code == 0x7f || (0x80..=0x9f).contains(&code);
            if control {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::trust::{build_entry, TrustGrantVia};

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
            allow_skill_scripts: false,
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
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        let outcome = gate(&enabled, &ws, false, false);
        let GateOutcome::Block { message } = outcome else {
            panic!("headless untrusted must fail closed, got {outcome:?}");
        };
        // #370: the remediation must name the two commands that actually work
        // from inside a refused workspace, in order, and must not advertise the
        // env one-shot as a CLI switch.
        let trust_add = message.find("kervan trust add").expect("names trust add");
        let reload = message
            .find("kervan config reload")
            .expect("names config reload");
        assert!(trust_add < reload, "grant first, then reload: {message}");
        assert!(message.contains("KERVAN_TRUST_WORKSPACE=1"), "{message}");
        assert!(
            message.contains("KERVAN_TRUST_WORKSPACE=1 is a daemon-startup one-shot only"),
            "the env one-shot is daemon-startup only: {message}"
        );
        assert!(
            !message.contains("KERVAN_TRUST_WORKSPACE=1 <launch command>"),
            "must not advertise the env one-shot for CLI use: {message}"
        );
        assert!(
            message.contains(canonicalize(&ws).to_string_lossy().as_ref()),
            "{message}"
        );
    }

    #[test]
    fn env_one_shot_allows_without_persistence() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let enabled = TrustGateConfig {
            allow_skill_scripts: false,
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
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        let GateOutcome::NeedsPrompt { canonical_path, .. } = gate(&enabled, &ws, false, true)
        else {
            panic!("expected NeedsPrompt");
        };
        assert_eq!(Path::new(&canonical_path), canonicalize(&ws));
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
    fn sanitize_display_neutralizes_terminal_escapes() {
        assert_eq!(sanitize_display("/tmp/ok"), "/tmp/ok");
        let crafted = "/tmp/\u{1b}]0;pwned\u{7}";
        let rendered = sanitize_display(crafted);
        assert!(!rendered.contains('\u{1b}'), "{rendered}");
        assert!(!rendered.contains('\u{7}'), "{rendered}");
        assert_eq!(sanitize_display("a\u{9f}b"), "a\u{fffd}b");
    }
}
