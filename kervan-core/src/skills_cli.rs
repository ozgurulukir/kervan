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
//
// #372 — `kervan-core skills install --bundled`: the bundled-skill installer.
// The algorithm (marker, hash comparison, preserve/backup/force semantics)
// lives in `kervan_core::skills_install` so the Unix and Windows installers
// share one implementation; this module only parses the flags and renders the
// report. PR 2 of #372 wires `install.sh` / `install.ps1` / packaging to it.

use kervan_core::config;
use kervan_core::discovery::skills::{
    discover_skills_diagnostic, ScanRoot, SkillDiagnostics, SkipReason,
};
use kervan_core::engine::trust::TrustGateConfig;
use kervan_core::skills_install::{
    self, default_target, install_bundled, InstallReport, InstallRequest, Outcome, SkillKind,
};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: kervan-core skills <command>

commands:
  skills status [--json] [--cwd <path>]   Show which skills loaded and why the others were skipped
                                          (re-scans the current workspace; --json for machine output)
  skills install --bundled --source <dir> [--force] [--json]
                                          Install the shipped bundled skills into <brand home>/skills.
                                          Marker-tracked (<skills>/.kervan-bundled.json): operator edits
                                          are preserved (skipped + backed up), never silently clobbered.
                                          --force overwrites everything (backing up first)";

/// Dispatch `skills` subcommands, returning the process exit code.
pub async fn handle(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("status") => run_status(&args[1..]).await,
        Some("install") => run_install(&args[1..]),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// skills install --bundled (#372)
// ══════════════════════════════════════════════════════════════════════

/// Parsed `skills install` options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallArgs {
    /// `--bundled`: only the bundled-set install is supported (the flag is
    /// required so a future `skills install <name>` cannot be confused with
    /// this mode by an installer script).
    pub bundled: bool,
    /// `--source <dir>`: the shipped tree to install from.
    pub source: PathBuf,
    /// `--force` / `--force-bundled`: overwrite regardless of marker state.
    pub force: bool,
    /// `--json`: machine-readable report.
    pub json: bool,
}

/// Parse the `skills install` option set. Returns the usage error message on
/// bad input (both `--flag value` and `--flag=value` forms are accepted, like
/// `skills status` and `trust add`).
pub fn parse_install_args(args: &[String]) -> Result<InstallArgs, String> {
    let mut bundled = false;
    let mut force = false;
    let mut json = false;
    let mut source: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--bundled" {
            bundled = true;
        } else if arg == "--force" || arg == "--force-bundled" {
            force = true;
        } else if arg == "--json" {
            json = true;
        } else if arg == "--source" {
            i += 1;
            match args.get(i) {
                Some(value) => source = Some(PathBuf::from(value)),
                None => return Err("skills install: --source requires a directory".to_string()),
            }
        } else if let Some(value) = arg.strip_prefix("--source=") {
            source = Some(PathBuf::from(value));
        } else {
            return Err(format!("skills install: unexpected argument '{arg}'"));
        }
        i += 1;
    }
    if !bundled {
        return Err(
            "skills install: --bundled is required (the bundled-skill installer is the only mode)"
                .to_string(),
        );
    }
    let source = source.ok_or_else(|| {
        "skills install: --source <dir> is required (the release tree's .kervan/skills)".to_string()
    })?;
    Ok(InstallArgs {
        bundled,
        source,
        force,
        json,
    })
}

/// Production entry point: `<brand home>/skills` + [`skills_install::utc_timestamp`]
/// + the crate's display version.
fn run_install(args: &[String]) -> i32 {
    let parsed = match parse_install_args(args) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}\n{USAGE}");
            return 2;
        }
    };
    // The target and version are resolved here (env-reading) so the actual
    // install stays a pure function of its request — that is what keeps the
    // tests hermetic without process-global `KERVAN_HOME` mutation.
    let Some(target) = default_target() else {
        eprintln!(
            "error: no state root (neither KERVAN_HOME nor HOME/USERPROFILE is set), so there \
             is nowhere to install skills — set KERVAN_HOME or HOME and retry"
        );
        return 1;
    };
    install_into(
        &parsed,
        target,
        kervan_core::brand::display_version(),
        skills_install::utc_timestamp(),
    )
}

/// Install with an injected target/version/timestamp and render the report.
/// Returns the process exit code: 0 on success, 1 on I/O failure.
pub fn install_into(
    args: &InstallArgs,
    target: PathBuf,
    version: String,
    timestamp: String,
) -> i32 {
    if !args.source.is_dir() {
        eprintln!(
            "skills install: --source '{}' is not a directory",
            args.source.display()
        );
        return 1;
    }
    let request = InstallRequest {
        source: args.source.clone(),
        target,
        version,
        force: args.force,
        timestamp,
    };
    match install_bundled(&request) {
        Ok(report) => {
            if args.json {
                match serde_json::to_string_pretty(&report) {
                    Ok(rendered) => println!("{rendered}"),
                    Err(error) => {
                        eprintln!("skills install: failed to serialize report: {error}");
                        return 1;
                    }
                }
            } else {
                print!("{}", render_install_report(&report));
            }
            0
        }
        Err(error) => {
            eprintln!(
                "skills install: failed to install from '{}' into '{}': {error}",
                request.source.display(),
                request.target.display()
            );
            1
        }
    }
}

/// Human-readable install report: one line per skill, then the outcome
/// summary and — when anything was left alone — the two actionable hints.
/// Pure function of the report, so it is directly testable.
pub fn render_install_report(report: &InstallReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Bundled skills — {} → {} (version {}, {})\n",
        report.source.display(),
        report.target.display(),
        report.version,
        if report.forced {
            "forced"
        } else {
            "safe upgrade"
        }
    ));
    for skill in &report.skills {
        let kind = match skill.kind {
            SkillKind::Dir => "dir",
            SkillKind::File => "file",
        };
        out.push_str(&format!(
            "  {:<10} {} ({kind})\n",
            skill.outcome.code(),
            skill.name
        ));
        match (&skill.outcome, &skill.backup_path) {
            (Outcome::Preserved, Some(backup)) => out.push_str(&format!(
                "             your version kept; a copy is at {}\n",
                backup.display()
            )),
            (Outcome::Forced, Some(backup)) => out.push_str(&format!(
                "             overwritten; the previous version is at {}\n",
                backup.display()
            )),
            _ => {}
        }
    }
    out.push_str(&format!("{}\n", report.summary()));
    if report.count(Outcome::Conflict) > 0 {
        out.push_str(
            "note: 'conflict' entries are not installer-managed (user-authored, or the marker is\n      absent/damaged); they were left untouched — re-run with --force to overwrite them\n",
        );
    }
    if report.count(Outcome::Preserved) > 0 {
        out.push_str(
            "note: 'preserved' entries differ from the bundled content that was installed; your edits\n      stay in place — re-run with --force to take the bundled version\n",
        );
    }
    out
}

// ══════════════════════════════════════════════════════════════════════
// skills status (#333)
// ══════════════════════════════════════════════════════════════════════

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

    // ── skills install --bundled (#372) ────────────────────────────────

    /// Shipped tree: one directory skill + one flat `.md` skill.
    fn bundled_source() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let alpha = dir.path().join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::write(
            alpha.join("SKILL.md"),
            "---\nname: alpha\ndescription: alpha\n---\n\nbody\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("beta.md"),
            "---\ndescription: beta\n---\n\nbeta body\n",
        )
        .unwrap();
        dir
    }

    fn args(source: &Path, force: bool, json: bool) -> InstallArgs {
        InstallArgs {
            bundled: true,
            source: source.to_path_buf(),
            force,
            json,
        }
    }

    #[test]
    fn parses_the_documented_install_flag_forms() {
        let parsed = parse_install_args(&[
            "--bundled".to_string(),
            "--source".to_string(),
            "/tmp/bundled".to_string(),
            "--force".to_string(),
            "--json".to_string(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            InstallArgs {
                bundled: true,
                source: PathBuf::from("/tmp/bundled"),
                force: true,
                json: true,
            }
        );

        // `--flag=value` form + `--force-bundled` alias (issue wording).
        let parsed = parse_install_args(&[
            "--bundled".to_string(),
            "--source=/tmp/bundled".to_string(),
            "--force-bundled".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.source, PathBuf::from("/tmp/bundled"));
        assert!(parsed.force);
        assert!(!parsed.json);
    }

    #[test]
    fn install_flag_errors_are_explicit() {
        let missing_bundled =
            parse_install_args(&["--source".to_string(), "/tmp/x".to_string()]).unwrap_err();
        assert!(
            missing_bundled.contains("--bundled is required"),
            "{missing_bundled}"
        );

        let missing_source = parse_install_args(&["--bundled".to_string()]).unwrap_err();
        assert!(
            missing_source.contains("--source <dir> is required"),
            "{missing_source}"
        );

        let dangling =
            parse_install_args(&["--bundled".to_string(), "--source".to_string()]).unwrap_err();
        assert!(
            dangling.contains("--source requires a directory"),
            "{dangling}"
        );

        let unknown =
            parse_install_args(&["--bundled".to_string(), "--recon-flag".to_string()]).unwrap_err();
        assert!(unknown.contains("unexpected argument"), "{unknown}");
    }

    #[test]
    fn install_into_writes_skills_and_the_marker() {
        let source = bundled_source();
        let target = tempfile::tempdir().unwrap();

        let code = install_into(
            &args(source.path(), false, false),
            target.path().to_path_buf(),
            "2026.11.3".to_string(),
            "20260115T101500Z".to_string(),
        );

        assert_eq!(code, 0);
        assert!(target.path().join("alpha/SKILL.md").is_file());
        assert!(target.path().join("beta.md").is_file());
        let marker = std::fs::read_to_string(
            target
                .path()
                .join(kervan_core::skills_install::MARKER_FILE_NAME),
        )
        .unwrap();
        assert!(marker.contains("\"version\": \"2026.11.3\""), "{marker}");
        assert!(marker.contains("\"alpha\""), "{marker}");
        assert!(marker.contains("\"kind\": \"file\""), "{marker}");
    }

    #[test]
    fn install_into_fails_on_a_missing_source_directory() {
        let target = tempfile::tempdir().unwrap();
        let code = install_into(
            &args(Path::new("/nonexistent/kervan/bundled"), false, false),
            target.path().to_path_buf(),
            "2026.11.3".to_string(),
            "20260115T101500Z".to_string(),
        );
        assert_eq!(code, 1, "missing --source must be a hard failure");
    }

    // ── #377: usage text + empty-source refusal ────────────────────────

    #[test]
    fn usage_lists_the_install_subcommand() {
        // `kervan-core skills` prints USAGE whenever the subcommand is missing
        // or unknown, so `install` has to be discoverable there (#377 defect 4).
        let status_line = USAGE
            .lines()
            .position(|line| line.trim_start().starts_with("skills status"))
            .expect("usage lists `skills status`");
        let install_line = USAGE
            .lines()
            .position(|line| line.trim_start().starts_with("skills install"))
            .expect("usage lists `skills install`");
        assert!(
            USAGE.contains("skills install --bundled --source <dir>"),
            "the documented flag set must be spelled out: {USAGE}"
        );
        // Both entries are described in the same block: the short command line
        // keeps its description inline, the longer `install` line wraps it onto
        // the following indented lines.
        let status_text = USAGE
            .lines()
            .nth(status_line)
            .expect("status line in range");
        assert!(
            status_text.contains("Show which skills loaded"),
            "status entry is described: {status_text}"
        );
        let install_description = USAGE
            .lines()
            .skip(install_line + 1)
            .take_while(|line| line.starts_with(' '))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            install_description
                .contains("Install the shipped bundled skills into <brand home>/skills"),
            "install entry is described, got: {install_description:?}"
        );
    }

    #[test]
    fn install_into_an_empty_source_exits_non_zero_and_writes_no_marker() {
        let target = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();

        // Populate first, so we can prove the refused run changed nothing.
        let source = bundled_source();
        assert_eq!(
            install_into(
                &args(source.path(), false, false),
                target.path().to_path_buf(),
                "2026.11.3".to_string(),
                "20260115T101500Z".to_string(),
            ),
            0
        );
        let marker = target
            .path()
            .join(kervan_core::skills_install::MARKER_FILE_NAME);
        let marker_before = std::fs::read(&marker).unwrap();

        let code = install_into(
            &args(empty.path(), false, true),
            target.path().to_path_buf(),
            "2026.11.3".to_string(),
            "20260115T101500Z".to_string(),
        );

        assert_eq!(code, 1, "an empty source must exit non-zero");
        assert_eq!(
            std::fs::read(&marker).unwrap(),
            marker_before,
            "a refused run must leave the marker byte-identical"
        );
        assert!(target.path().join("alpha/SKILL.md").is_file());
    }

    #[test]
    fn install_report_renders_every_outcome_and_the_hints() {
        let source = bundled_source();
        let target = tempfile::tempdir().unwrap();
        install_into(
            &args(source.path(), false, false),
            target.path().to_path_buf(),
            "2026.11.3".to_string(),
            "20260115T101500Z".to_string(),
        );
        // Edit one bundled skill, and leave a user-authored collision behind.
        std::fs::write(target.path().join("alpha/SKILL.md"), "operator edit").unwrap();

        let report = install_bundled(&InstallRequest {
            source: source.path().to_path_buf(),
            target: target.path().to_path_buf(),
            version: "2026.11.3".to_string(),
            force: false,
            timestamp: "20260115T101500Z".to_string(),
        })
        .unwrap();
        let text = render_install_report(&report);

        assert!(text.contains("Bundled skills —"), "{text}");
        assert!(text.contains("preserved  alpha (dir)"), "{text}");
        assert!(text.contains("current    beta (file)"), "{text}");
        assert!(text.contains("your version kept; a copy is at"), "{text}");
        assert!(text.contains("1 preserved"), "{text}");
        assert!(text.contains("--force"), "{text}");
    }

    #[test]
    fn install_report_is_json_serializable() {
        let source = bundled_source();
        let target = tempfile::tempdir().unwrap();
        let report = install_bundled(&InstallRequest {
            source: source.path().to_path_buf(),
            target: target.path().to_path_buf(),
            version: "2026.11.3".to_string(),
            force: false,
            timestamp: "20260115T101500Z".to_string(),
        })
        .unwrap();
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["forced"], false);
        assert_eq!(json["version"], "2026.11.3");
        assert_eq!(json["skills"].as_array().unwrap().len(), 2);
        assert_eq!(json["skills"][0]["outcome"], "installed");
    }
}
