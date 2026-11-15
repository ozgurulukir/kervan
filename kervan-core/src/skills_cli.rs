// #333 — `kervan-core skills status`: the operator-facing view of skill
// discovery.
//
// Discovery reports skip/hide reasons to stderr only, which is invisible in
// daemon mode (no TTY). This subcommand re-runs the SAME pipeline through
// `discover_skills_diagnostic` (v1 is re-scan based: it does not query the
// running daemon) and prints, per scan root, what loaded and what did not —
// with a machine-readable reason for every skip. `--json` is the
// machine-readable form.
//
// Daemon-IPC aggregation of the last daemon-side scan is a documented
// follow-up; a re-scan is correct if slightly redundant.

use kervan_core::config;
use kervan_core::discovery::skills::{
    discover_skills_diagnostic, ScanRoot, SkillDiagnostics, SkipReason,
};
use kervan_core::engine::trust::TrustGateConfig;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: kervan-core skills <command>

commands:
  skills status [--json] [--cwd <path>]   Show which skills loaded and why the others were skipped
                                          (re-scans the current workspace; --json for machine output)";

/// Dispatch `skills` subcommands, returning the process exit code.
pub async fn handle(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("status") => run_status(&args[1..]).await,
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// Parse the small `skills status` option set and render the report.
async fn run_status(args: &[String]) -> i32 {
    let mut json = false;
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--json" {
            json = true;
        } else if arg == "--cwd" {
            i += 1;
            match args.get(i) {
                Some(value) => cwd = PathBuf::from(value),
                None => {
                    eprintln!("skills status: --cwd requires a path\n{USAGE}");
                    return 2;
                }
            }
        } else if let Some(value) = arg.strip_prefix("--cwd=") {
            cwd = PathBuf::from(value);
        } else {
            eprintln!("skills status: unexpected argument '{arg}'\n{USAGE}");
            return 2;
        }
        i += 1;
    }

    // Live config gate — exactly what the daemon would load, so the report
    // explains the daemon's behavior (not a gate-less scan's).
    let kervan_config = config::load_hierarchical_config(None, &cwd, None);
    let diagnostics = discover_skills_diagnostic(&cwd, Some(&kervan_config.trust_gate)).await;

    if json {
        match serde_json::to_string_pretty(&diagnostics) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => {
                eprintln!("skills status: failed to serialize diagnostics: {error}");
                return 1;
            }
        }
    } else {
        print!("{}", render_text(&diagnostics, &kervan_config.trust_gate));
    }
    0
}

/// Skip-reason detail rendered after the reason token, so the line is
/// actionable on its own (`--json` keeps the same information structured).
fn reason_detail(reason: &SkipReason) -> String {
    match reason {
        SkipReason::NoFrontmatter => {
            "no parseable frontmatter block in SKILL.md (needs name/description between --- markers)"
                .to_string()
        }
        SkipReason::MissingDescription => {
            "frontmatter has no description (or an empty one); descriptions are required".to_string()
        }
        SkipReason::ShadowedByPrecedence { by } => format!(
            "shadowed by an earlier scan root: {} (precedence: project/.kervan > project/.agents > brand home <KERVAN_HOME|~/.kervan>/skills > legacy ~/.kervan/skills > ~/.agents/skills)",
            by.display()
        ),
        SkipReason::TrustHidden { workspace_sha } => format!(
            "workspace is not trusted and trust_gate.enabled=true (workspace sha {workspace_sha}); run `kervan-core trust add <path>`"
        ),
    }
}

/// Human-readable report: one block per scan root with the loaded skills
/// and the skipped entries, then a reason-count summary. Pure function of
/// the diagnostics snapshot (no I/O, no env), so it is directly testable.
pub fn render_text(diagnostics: &SkillDiagnostics, gate: &TrustGateConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Skill diagnostics — {}\n",
        diagnostics.cwd.display()
    ));
    out.push_str(&format!(
        "trust gate: {}\n\n",
        if gate.enabled {
            "enabled (fail-closed: untrusted project skills are hidden)"
        } else {
            "shadow (untrusted project skills load; audited only)"
        }
    ));

    for root in &diagnostics.roots {
        let (loaded, skipped) = entries_for_root(diagnostics, root);
        out.push_str(&format!(
            "{}  [{} · {} · {}]\n",
            root.path.display(),
            root.source,
            root.origin,
            if root.present { "present" } else { "absent" }
        ));
        if loaded.is_empty() && skipped.is_empty() {
            out.push_str("  (no skills)\n");
        }
        for skill in &loaded {
            out.push_str(&format!(
                "  loaded   {} ({}) — {}\n",
                skill.name,
                skill.origin,
                skill.description.as_deref().unwrap_or("(no description)")
            ));
        }
        for entry in &skipped {
            out.push_str(&format!(
                "  skipped  {} [{}] — {}\n",
                entry
                    .name_hint
                    .as_deref()
                    .unwrap_or_else(|| entry.path.to_str().unwrap_or("<unknown>")),
                entry.reason.code(),
                reason_detail(&entry.reason)
            ));
            out.push_str(&format!("             at {}\n", entry.path.display()));
        }
        out.push('\n');
    }

    out.push_str(&format!(
        "{} loaded, {} skipped ({} no_frontmatter, {} missing_description, {} shadowed_by_precedence, {} trust_hidden)\n",
        diagnostics.loaded.len(),
        diagnostics.skipped.len(),
        diagnostics.count("no_frontmatter"),
        diagnostics.count("missing_description"),
        diagnostics.count("shadowed_by_precedence"),
        diagnostics.count("trust_hidden"),
    ));
    out
}

/// Loaded/skipped entries belonging to one scan root (innermost match).
fn entries_for_root<'a>(
    diagnostics: &'a SkillDiagnostics,
    root: &ScanRoot,
) -> (
    Vec<&'a kervan_core::discovery::skills::SkillInfo>,
    Vec<&'a kervan_core::discovery::skills::SkippedSkill>,
) {
    let belongs = |path: &Path| {
        diagnostics
            .root_for(path)
            .map(|owner| owner.path == root.path)
            .unwrap_or(false)
    };
    (
        diagnostics
            .loaded
            .iter()
            .filter(|skill| belongs(Path::new(&skill.path)))
            .collect(),
        diagnostics
            .skipped
            .iter()
            .filter(|entry| belongs(&entry.path))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::discovery::skills::{SkillInfo, SkippedSkill};

    fn skill(name: &str, path: &str, origin: &str) -> SkillInfo {
        SkillInfo {
            name: name.to_string(),
            path: path.to_string(),
            source: "project".to_string(),
            description: Some(format!("{name} description")),
            origin: origin.to_string(),
        }
    }

    fn diagnostics_fixture() -> SkillDiagnostics {
        let root = PathBuf::from("/ws/.kervan/skills");
        SkillDiagnostics {
            cwd: PathBuf::from("/ws"),
            roots: vec![ScanRoot {
                path: root.clone(),
                source: "project".to_string(),
                origin: "kervan".to_string(),
                scope: "project".to_string(),
                present: true,
            }],
            loaded: vec![skill(
                "good-skill",
                "/ws/.kervan/skills/good/SKILL.md",
                "kervan",
            )],
            skipped: vec![SkippedSkill {
                path: root.join("bad").join("SKILL.md"),
                name_hint: Some("bad".to_string()),
                reason: SkipReason::NoFrontmatter,
            }],
        }
    }

    #[test]
    fn renders_loaded_and_skipped_with_reasons_per_root() {
        let text = render_text(&diagnostics_fixture(), &TrustGateConfig::default());
        assert!(text.contains("Skill diagnostics — /ws"), "{text}");
        assert!(text.contains("shadow"), "shadow gate named: {text}");
        assert!(text.contains("loaded   good-skill (kervan)"), "{text}");
        assert!(text.contains("skipped  bad [no_frontmatter]"), "{text}");
        assert!(text.contains("no parseable frontmatter"), "{text}");
        assert!(
            text.contains("1 loaded, 1 skipped (1 no_frontmatter, 0 missing_description"),
            "{text}"
        );
    }

    #[test]
    fn renders_trust_hidden_reason_detail() {
        let mut diagnostics = diagnostics_fixture();
        diagnostics.skipped = vec![SkippedSkill {
            path: PathBuf::from("/ws/.kervan/skills/hidden/SKILL.md"),
            name_hint: Some("hidden".to_string()),
            reason: SkipReason::TrustHidden {
                workspace_sha: "abc123".to_string(),
            },
        }];
        let text = render_text(&diagnostics, &TrustGateConfig::default());
        assert!(text.contains("skipped  hidden [trust_hidden]"), "{text}");
        assert!(text.contains("kervan-core trust add"), "{text}");
        assert!(text.contains("abc123"), "{text}");
    }

    #[test]
    fn json_output_is_machine_readable() {
        let json = serde_json::to_value(diagnostics_fixture()).expect("serializes");
        assert_eq!(json["cwd"], "/ws");
        assert_eq!(json["roots"][0]["origin"], "kervan");
        assert_eq!(json["loaded"][0]["name"], "good-skill");
        assert_eq!(json["skipped"][0]["reason"]["kind"], "no_frontmatter");
        assert_eq!(json["skipped"][0]["name_hint"], "bad");
    }

    #[test]
    fn empty_root_renders_placeholder() {
        let diagnostics = SkillDiagnostics {
            cwd: PathBuf::from("/empty"),
            roots: vec![ScanRoot {
                path: PathBuf::from("/empty/.kervan/skills"),
                source: "project".to_string(),
                origin: "kervan".to_string(),
                scope: "project".to_string(),
                present: false,
            }],
            loaded: Vec::new(),
            skipped: Vec::new(),
        };
        let text = render_text(&diagnostics, &TrustGateConfig::default());
        assert!(text.contains("[project · kervan · absent]"), "{text}");
        assert!(text.contains("(no skills)"), "{text}");
        assert!(text.contains("0 loaded, 0 skipped"), "{text}");
    }
}
