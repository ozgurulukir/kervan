// Shell-level `kervan-core trust` subcommands (add | list | revoke).
//
// The registry is the global config's `trust_gate.trusted_workspaces`; the
// canonicalization + sha256 keying live in `engine::trust` and are shared
// with the daemon-side gate, so a path granted here is the path the daemon
// resolves. The TS `kervan` CLI forwards `trust` to this binary instead of
// reimplementing canonicalization, keeping one hashing implementation.

use kervan_core::cli_args::{is_flag_like, take_value_flag, ValueOutcome};
use kervan_core::config;
use kervan_core::engine::trust::{self, TrustGrantVia, TrustScope};
use std::path::Path;

pub const USAGE: &str = "usage: kervan-core trust <command>\n\ncommands:\n  trust add <path> [--scope full|read-only]   Trust a workspace (default scope: full)\n  trust list                                  List trusted workspaces\n  trust revoke <path|sha256>                  Revoke by path or registry digest";

/// Dispatch `trust` subcommands and return the process exit code. Emits
/// `trust.granted` / `trust.revoked` records to the fleet event feed.
pub fn handle(args: &[String]) -> i32 {
    let config_path = config::config_path();
    match args.first().map(String::as_str) {
        Some("add") => match run_add(&config_path, &args[1..]) {
            Ok(entry) => {
                let feed = kervan_core::mesh::events_feed::init_global_default();
                trust::emit_to(Some(feed), trust::granted_event(&entry, false));
                println!(
                    "Trusted '{}' (scope={:?}, sha={})\nconfig: {}",
                    entry.canonical_path,
                    entry.scope,
                    entry.path_sha256,
                    config_path.display()
                );
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        },
        Some("list") => {
            run_list(&config_path);
            0
        }
        Some("revoke") => match execute_revoke(&config_path, &args[1..]) {
            Ok((_, Some(entry))) => {
                let feed = kervan_core::mesh::events_feed::init_global_default();
                trust::emit_to(Some(feed), trust::revoked_event(&entry));
                println!(
                    "Revoked '{}'\nconfig: {}",
                    entry.canonical_path,
                    config_path.display()
                );
                0
            }
            Ok((target, None)) => {
                eprintln!("{}", format_revoke_not_found(&target));
                1
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        },
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// Parse `--scope full|read-only` (both `--scope v` and `--scope=v` forms)
/// and the positional path. Returns a usage error string on bad input.
fn parse_add_args(args: &[String]) -> Result<(std::path::PathBuf, TrustScope), String> {
    let mut scope = TrustScope::Full;
    let mut path: Option<std::path::PathBuf> = None;
    let mut end_of_flags = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !end_of_flags {
            if arg == "--" {
                end_of_flags = true;
                i += 1;
                continue;
            }
            if let Some((outcome, consumed)) = take_value_flag(args, i, "--scope") {
                i += consumed;
                let value = match outcome {
                    ValueOutcome::Found(value) => value,
                    _ => return Err("trust add: --scope requires a value".to_string()),
                };
                scope = parse_scope(value).ok_or_else(|| {
                    format!("trust add: invalid --scope '{value}' (expected full or read-only)")
                })?;
                continue;
            }
            if is_flag_like(arg) {
                return Err(format!("trust add: unrecognized flag '{arg}'"));
            }
        }
        if path.is_none() {
            path = Some(std::path::PathBuf::from(arg));
        } else {
            return Err("trust add: exactly one path expected".to_string());
        }
        i += 1;
    }
    let path = path.ok_or("trust add: a workspace path is required")?;
    Ok((path, scope))
}

fn parse_scope(value: &str) -> Option<TrustScope> {
    match value {
        "full" => Some(TrustScope::Full),
        "read-only" => Some(TrustScope::ReadOnly),
        _ => None,
    }
}

/// Grant trust for a path: compute the canonical entry, upsert it into the
/// config file, return it (the caller emits the feed record). Test seam:
/// `config_path` is injected.
pub fn run_add(config_path: &Path, args: &[String]) -> Result<trust::TrustedWorkspace, String> {
    let (path, scope) = parse_add_args(args)?;
    let entry = trust::build_entry(&path, scope, TrustGrantVia::Cli);
    trust::upsert_entry_to(config_path, entry.clone())
        .map_err(|e| format!("trust add: failed to persist registry: {e}"))?;
    Ok(entry)
}

pub fn format_list_output(config_path: &Path) -> String {
    let cfg = config::load_config_from(config_path);
    let entries = &cfg.trust_gate.trusted_workspaces;
    let mut lines = vec![format!("config: {}", config_path.display())];
    if entries.is_empty() {
        lines.push(format!(
            "No trusted workspaces (gate enabled: {})",
            cfg.trust_gate.enabled
        ));
        return lines.join("\n");
    }
    lines.push(format!(
        "gate enabled: {} — {} entr{}:",
        cfg.trust_gate.enabled,
        entries.len(),
        if entries.len() == 1 { "y" } else { "ies" }
    ));
    for e in entries {
        let sha_prefix = e.path_sha256.get(..12).unwrap_or(&e.path_sha256);
        lines.push(format!(
            "  {}  {:?}  via={:?}  {}  {}",
            sha_prefix,
            e.scope,
            e.via,
            e.added_at,
            trust::sanitize_display(&e.canonical_path)
        ));
    }
    lines.join("\n")
}

/// Print one line per registry entry (digest prefix first, so `revoke` can
/// be copy-pasted from the output).
pub fn run_list(config_path: &Path) {
    println!("{}", format_list_output(config_path));
}

/// Parse the revoke target: exactly one positional (path or sha256),
/// mirroring `parse_add_args` -- a leading `--` ends flag parsing so a
/// flag-looking path can be named, and any other flag-like token is
/// rejected instead of being silently treated as the target (#1308).
fn parse_revoke_args(args: &[String]) -> Result<String, String> {
    let mut target: Option<String> = None;
    let mut end_of_flags = false;
    for arg in args {
        if !end_of_flags {
            if arg == "--" {
                end_of_flags = true;
                continue;
            }
            if is_flag_like(arg) {
                return Err(format!("trust revoke: unrecognized flag '{arg}'"));
            }
        }
        if target.is_none() {
            target = Some(arg.clone());
        } else {
            return Err("trust revoke: exactly one path or sha256 expected".to_string());
        }
    }
    target.ok_or_else(|| "trust revoke: a path or sha256 digest is required".to_string())
}

fn format_revoke_not_found(target: &str) -> String {
    format!("trust revoke: no matching entry for '{target}'")
}

fn execute_revoke(
    config_path: &Path,
    args: &[String],
) -> Result<(String, Option<trust::TrustedWorkspace>), String> {
    let target = parse_revoke_args(args)?;
    let removed =
        trust::revoke_from(config_path, &target).map_err(|e| format!("trust revoke: {e}"))?;
    Ok((target, removed))
}

/// Revoke by path or digest; `Ok(None)` = no matching entry.
pub fn run_revoke(
    config_path: &Path,
    args: &[String],
) -> Result<Option<trust::TrustedWorkspace>, String> {
    execute_revoke(config_path, args).map(|(_, removed)| removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_then_list_then_revoke_round_trip() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let entry = run_add(
            &cfg_path,
            &[
                ws.to_string_lossy().to_string(),
                "--scope".into(),
                "read-only".into(),
            ],
        )
        .expect("add succeeds");
        assert_eq!(entry.scope, TrustScope::ReadOnly);
        assert_eq!(entry.via, TrustGrantVia::Cli);

        // Persisted and resolvable by the same key the gate uses.
        let cfg = config::load_config_from(&cfg_path);
        assert_eq!(cfg.trust_gate.trusted_workspaces.len(), 1);
        assert_eq!(
            trust::lookup(&cfg.trust_gate.trusted_workspaces, &ws),
            trust::TrustDecision::Trusted {
                scope: TrustScope::ReadOnly
            }
        );

        // Re-add same path (different scope) upserts instead of duplicating.
        run_add(&cfg_path, &[ws.to_string_lossy().to_string()]).unwrap();
        let cfg = config::load_config_from(&cfg_path);
        assert_eq!(cfg.trust_gate.trusted_workspaces.len(), 1);
        assert_eq!(cfg.trust_gate.trusted_workspaces[0].scope, TrustScope::Full);

        // Revoke by path.
        let removed = run_revoke(&cfg_path, &[ws.to_string_lossy().to_string()])
            .unwrap()
            .expect("entry removed");
        assert_eq!(removed.path_sha256, entry.path_sha256);
        let cfg = config::load_config_from(&cfg_path);
        assert!(cfg.trust_gate.trusted_workspaces.is_empty());

        // Revoke again → None.
        assert!(run_revoke(&cfg_path, &[ws.to_string_lossy().to_string()])
            .unwrap()
            .is_none());
    }

    #[test]
    fn revoke_by_sha_prefixless_digest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let ws = tmp.path().join("ws2");
        std::fs::create_dir_all(&ws).unwrap();
        run_add(&cfg_path, &[ws.to_string_lossy().to_string()]).unwrap();
        let cfg = config::load_config_from(&cfg_path);
        let sha = cfg.trust_gate.trusted_workspaces[0].path_sha256.clone();
        let removed = run_revoke(&cfg_path, &[sha])
            .unwrap()
            .expect("digest match removes");
        assert_eq!(
            removed.canonical_path,
            trust::canonicalize(&ws).to_string_lossy()
        );
    }

    #[test]
    fn add_arg_errors() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        assert!(run_add(&cfg_path, &[]).is_err());
        assert!(run_add(
            &cfg_path,
            &["--scope".into(), "bogus".into(), "/tmp".into()]
        )
        .is_err());
        assert!(run_add(&cfg_path, &["--wat".into()]).is_err());
        assert!(run_add(&cfg_path, &["/a".into(), "/b".into()]).is_err());
    }

    #[test]
    fn list_on_missing_config_is_empty() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("nested").join("config.json");
        let output = format_list_output(&cfg_path);
        assert!(output.contains(&format!("config: {}", cfg_path.display())));
        assert!(output.contains("gate enabled: true"));
        assert!(cfg_path.exists(), "load creates defaults");
    }

    #[test]
    fn add_accepts_end_of_flags_separator_for_dash_prefixed_paths() {
        let args = ["--scope=read-only", "--", "--weird-workspace"].map(str::to_string);
        let (path, scope) = parse_add_args(&args).unwrap();
        assert_eq!(path, std::path::PathBuf::from("--weird-workspace"));
        assert_eq!(scope, TrustScope::ReadOnly);
        assert!(parse_add_args(&["--weird-workspace".to_string()]).is_err());
    }

    #[test]
    fn add_rejects_empty_scope_and_flag_like_scope_values() {
        for bad in [
            vec!["/ws", "--scope="],
            vec!["/ws", "--scope", "--json"],
            vec!["/ws", "--scope", "-h"],
        ] {
            let bad: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
            let err = parse_add_args(&bad).unwrap_err();
            assert!(err.contains("--scope requires a value"), "{err}");
        }
    }

    #[test]
    fn revoke_accepts_plain_path_and_digest() {
        assert_eq!(
            parse_revoke_args(&["/some/ws".to_string()]).unwrap(),
            "/some/ws"
        );
        let sha = "a".repeat(64);
        assert_eq!(parse_revoke_args(std::slice::from_ref(&sha)).unwrap(), sha);
        // Bare `-` is a positional, not a flag (is_flag_like excludes it).
        assert_eq!(parse_revoke_args(&["-".to_string()]).unwrap(), "-");
    }

    #[test]
    fn revoke_end_of_flags_allows_flag_named_target() {
        // #1308: `--` ends flag parsing (parity with `trust add`).
        assert_eq!(
            parse_revoke_args(&["--".to_string(), "--weird-workspace".to_string()]).unwrap(),
            "--weird-workspace"
        );
    }

    #[test]
    fn revoke_rejects_flag_like_extra_and_missing_targets() {
        let err = parse_revoke_args(&["--json".to_string()]).unwrap_err();
        assert!(err.contains("unrecognized flag '--json'"), "{err}");
        let err = parse_revoke_args(&["/ws".to_string(), "extra".to_string()]).unwrap_err();
        assert!(err.contains("exactly one"), "{err}");
        let err = parse_revoke_args(&[]).unwrap_err();
        assert!(err.contains("required"), "{err}");
        let err = parse_revoke_args(&["--".to_string()]).unwrap_err();
        assert!(err.contains("required"), "{err}");
    }

    #[test]
    fn revoke_not_found_formats_parsed_target_without_separator() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let (target, removed) =
            execute_revoke(&cfg_path, &["--".to_string(), "--missing".to_string()]).unwrap();
        assert!(removed.is_none());
        assert_eq!(target, "--missing");
        assert_eq!(
            format_revoke_not_found(&target),
            "trust revoke: no matching entry for '--missing'"
        );
    }
}
