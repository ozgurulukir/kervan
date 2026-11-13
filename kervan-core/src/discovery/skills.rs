use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::fs;

use super::frontmatter;
use crate::engine::trust::{self, TrustDecision, TrustGateConfig};
use crate::mesh::events_feed::FeedEvent;

/// A discovered skill
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub path: String,
    pub source: String, // "user", "project", "managed"
    pub description: Option<String>,
    /// Which directory convention the skill was found under (#322):
    /// [`ORIGIN_KERVAN`] ("kervan") for the client-native `.kervan` roots
    /// and plugin roots, [`ORIGIN_AGENTS`] ("agents") for the cross-client
    /// `.agents/skills/` roots (agentskills.io convention). Drives
    /// precedence and future telemetry; `#[serde(default)]` keeps
    /// deserializing older IPC/catalog payloads that lack the field.
    #[serde(default)]
    pub origin: String,
}

/// Scan-root convention tags for [`SkillInfo::origin`] (#322).
pub const ORIGIN_KERVAN: &str = "kervan";
pub const ORIGIN_AGENTS: &str = "agents";

/// Which trust domain a scanned skill belongs to (#321). Tagged from the
/// scan ROOT — everything under `<cwd>/.kervan/...` (skills and plugin
/// skills) is [`Scope::Project`], everything under `$HOME/.kervan/...` is
/// [`Scope::User`] — never by string-matching the serialized `source`
/// field. User-scope skills come from the operator's own home and are
/// never gated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Project,
    User,
}

/// Process-global audit-once bookkeeping (#321). Shadow `workspace.untrusted`
/// records are emitted at most once per canonical workspace, and fail-closed
/// `trust.blocked` records at most once per (canonical workspace, skill) —
/// discovery runs at startup AND on every Skill `__list__` call, so
/// un-deduped emission would spam the fleet feed with identical records.
static SHADOW_AUDITED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static BLOCKED_AUDITED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Insert `key` into the dedupe set, returning true on first sight. Poison
/// recovery keeps the audit path alive after a panicking thread.
fn audited_once(set: &'static OnceLock<Mutex<HashSet<String>>>, key: String) -> bool {
    let mut guard = set
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.insert(key)
}

/// Scan for skills in standard directories relative to cwd and home.
/// Skills are markdown files in `.kervan/skills/` (client-native) and
/// `.agents/skills/` (cross-client convention, #322) directories.
/// Directory format: skill-name/SKILL.md or skill-name.md
///
/// Legacy entry point: identical to `discover_skills_gated(cwd, None)`.
pub async fn discover_skills(cwd: &Path) -> Vec<SkillInfo> {
    discover_skills_gated(cwd, None).await
}

/// Trust-gated skill discovery (#321). Project-scope skills are gated on
/// workspace trust using the caller's `TrustGateConfig` snapshot:
///
/// | gate | project-scope skills from an untrusted workspace | user-scope skills |
/// |---|---|---|
/// | `None` (legacy caller) | loaded, never audited | loaded |
/// | `enabled: false` (shadow) | loaded + one `workspace.untrusted` audit record | loaded |
/// | `enabled: true` (fail-closed) | hidden from the catalog + `trust.blocked` audit | loaded |
///
/// `None` = no gate snapshot available: behave exactly as the ungated scan
/// with zero behavior delta (this is what [`discover_skills`] delegates to).
/// One `trust::lookup` per call, anchored on `cwd` — `lookup` canonicalizes
/// with the same git-toplevel binding as grant time, so sessions started in
/// nested directories hit the same registry entry.
pub async fn discover_skills_gated(cwd: &Path, gate: Option<&TrustGateConfig>) -> Vec<SkillInfo> {
    discover_skills_gated_with_home(cwd, gate, dirs_path().as_deref()).await
}

/// [`discover_skills_gated`] with an explicit user home — test seam that
/// keeps user-scope prompt/catalog tests hermetic without process-global
/// `HOME` races (#322).
pub(crate) async fn discover_skills_gated_with_home(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    home: Option<&Path>,
) -> Vec<SkillInfo> {
    let scoped = discover_skills_scoped_with_home(cwd, home).await;
    let Some(gate) = gate else {
        return sort_by_name(scoped.into_iter().map(|(skill, _)| skill).collect());
    };
    let (skills, events) = apply_project_trust_gate(scoped, gate, cwd);
    for event in events {
        // Explicit-feed-less emission: the process-global feed (a no-op
        // until the bootstrap installs it, so library tests stay hermetic).
        trust::emit_to(None, event);
    }
    sort_by_name(skills)
}

/// Scan all skill roots, tagging every result with its root's trust
/// [`Scope`]. Personal roots are scanned in the documented precedence
/// order and deduped first-wins (#322); plugin roots are appended
/// unchanged (no dedupe).
pub(crate) async fn discover_skills_scoped(cwd: &Path) -> Vec<(SkillInfo, Scope)> {
    discover_skills_scoped_with_home(cwd, dirs_path().as_deref()).await
}

/// [`discover_skills_scoped`] with an explicit user home — test seam that
/// keeps user-scope tests hermetic without process-global `HOME` races.
pub(crate) async fn discover_skills_scoped_with_home(
    cwd: &Path,
    home: Option<&Path>,
) -> Vec<(SkillInfo, Scope)> {
    // Personal roots, in the documented precedence order (#322):
    // project scope beats user scope; within a scope the client-native
    // `.kervan` root beats the cross-client `.agents` root. Same-name
    // skills in later roots shadow — resolved by first-wins dedupe below.
    let mut personal: Vec<(SkillInfo, Scope)> = Vec::new();

    // Project native: <cwd>/.kervan/skills/
    if let Ok(entries) = scan_skills_dir(
        &cwd.join(".kervan").join("skills"),
        "project",
        Scope::Project,
        ORIGIN_KERVAN,
    )
    .await
    {
        personal.extend(entries);
    }

    // Project cross-client: <cwd>/.agents/skills/
    if let Ok(entries) = scan_skills_dir(
        &cwd.join(".agents").join("skills"),
        "project",
        Scope::Project,
        ORIGIN_AGENTS,
    )
    .await
    {
        personal.extend(entries);
    }

    if let Some(home) = home {
        // User native: ~/.kervan/skills/
        if let Ok(entries) = scan_skills_dir(
            &home.join(".kervan").join("skills"),
            "user",
            Scope::User,
            ORIGIN_KERVAN,
        )
        .await
        {
            personal.extend(entries);
        }

        // User cross-client: ~/.agents/skills/
        if let Ok(entries) = scan_skills_dir(
            &home.join(".agents").join("skills"),
            "user",
            Scope::User,
            ORIGIN_AGENTS,
        )
        .await
        {
            personal.extend(entries);
        }
    }

    // First-wins dedupe across the four personal roots ONLY (#322): a
    // same-name skill from a later root is dropped with a shadow warning.
    let mut skills = dedupe_personal_first_wins(personal);

    // Plugin skills — order and no-dedupe behavior unchanged: a plugin
    // entry never shadows and is never shadowed, so consumers relying on
    // per-plugin listings keep seeing every entry (#322 compat).
    if let Some(home) = home {
        let user_plugins = home.join(".kervan").join("plugins");
        if let Ok(plugin_skills) = scan_plugin_skills(&user_plugins, Scope::User).await {
            skills.extend(plugin_skills);
        }
    }
    let project_plugins = cwd.join(".kervan").join("plugins");
    if let Ok(plugin_skills) = scan_plugin_skills(&project_plugins, Scope::Project).await {
        skills.extend(plugin_skills);
    }

    skills
}

/// First-wins dedupe across the personal scan roots (#322). The scan
/// vector arrives in documented precedence order (project/.kervan →
/// project/.agents → ~/.kervan → ~/.agents), so the FIRST entry under a
/// final skill name is the precedence winner; later same-name entries are
/// dropped, each reported with a one-line shadow warning naming the
/// dropped path. Plugin entries never enter this function — they keep the
/// historical no-dedupe behavior.
fn dedupe_personal_first_wins(scoped: Vec<(SkillInfo, Scope)>) -> Vec<(SkillInfo, Scope)> {
    let (kept, shadowed) = partition_first_wins(scoped);
    for skill in &shadowed {
        eprintln!(
            "kervan skills: '{}' from {} is shadowed by an earlier scan root (precedence: project/.kervan > project/.agents > ~/.kervan > ~/.agents); dropped {}",
            skill.name, skill.source, skill.path
        );
    }
    kept
}

/// Pure first-wins partition behind [`dedupe_personal_first_wins`]:
/// `(winners in input order, shadowed entries)`. Exposed for tests so
/// dedupe determinism and shadowing can be pinned without capturing
/// stderr.
pub(crate) fn partition_first_wins(
    scoped: Vec<(SkillInfo, Scope)>,
) -> (Vec<(SkillInfo, Scope)>, Vec<SkillInfo>) {
    let mut kept = Vec::with_capacity(scoped.len());
    let mut shadowed = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (skill, scope) in scoped {
        if seen.insert(skill.name.clone()) {
            kept.push((skill, scope));
        } else {
            shadowed.push(skill);
        }
    }
    (kept, shadowed)
}

/// Partition scanned skills by the workspace trust verdict (#321). Pure
/// apart from the process-global audit-once dedupe sets, so tests can pin
/// the produced audit records without a feed:
///
/// - `enabled && untrusted`: drop project-scope entries (fail-closed), one
///   `trust.blocked` record per hidden skill;
/// - `!enabled && untrusted`: keep everything (shadow), one
///   `workspace.untrusted` record for the workspace — emitted only when
///   project-scope skills actually exist, i.e. the record means "skills from
///   an untrusted workspace were injected";
/// - trusted (any scope — loading a skill is a read, so `read-only`
///   suffices): keep everything, no records.
pub(crate) fn apply_project_trust_gate(
    scoped: Vec<(SkillInfo, Scope)>,
    gate: &TrustGateConfig,
    cwd: &Path,
) -> (Vec<SkillInfo>, Vec<FeedEvent>) {
    // One lookup per discovery call, anchored on the caller's cwd.
    if !matches!(
        trust::lookup(&gate.trusted_workspaces, cwd),
        TrustDecision::Untrusted { .. }
    ) {
        return (
            scoped.into_iter().map(|(skill, _)| skill).collect(),
            Vec::new(),
        );
    }

    let canonical = trust::canonicalize(cwd);
    let canonical_str = canonical.to_string_lossy().into_owned();
    let sha = trust::path_sha256(&canonical);
    let mut events = Vec::new();

    if gate.enabled {
        // Fail-closed: hide project-scope entries, audit each hidden skill
        // once per process (repeated `__list__` calls must not re-spam).
        let mut kept = Vec::new();
        for (skill, scope) in scoped {
            if scope == Scope::Project {
                if audited_once(&BLOCKED_AUDITED, format!("{}:{}", sha, skill.name)) {
                    events.push(trust::skill_blocked_event(
                        &canonical_str,
                        &sha,
                        &skill.name,
                    ));
                }
            } else {
                kept.push(skill);
            }
        }
        (kept, events)
    } else {
        // Shadow: keep everything (visibility unchanged), audit once.
        let has_project_skills = scoped.iter().any(|(_, scope)| *scope == Scope::Project);
        if has_project_skills && audited_once(&SHADOW_AUDITED, sha.clone()) {
            events.push(trust::workspace_untrusted_event(&canonical_str, &sha));
        }
        (scoped.into_iter().map(|(skill, _)| skill).collect(), events)
    }
}

/// Scan all plugins in a plugins directory for skills subdirectories.
async fn scan_plugin_skills(
    plugins_dir: &Path,
    scope: Scope,
) -> Result<Vec<(SkillInfo, Scope)>, std::io::Error> {
    let mut skills = Vec::new();
    let mut entries = fs::read_dir(plugins_dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_type().await?.is_dir() {
            continue;
        }
        let plugin_name = entry.file_name().to_string_lossy().to_string();
        let skills_subdir = entry.path().join("skills");
        let source = format!("plugin:{}", plugin_name);
        if let Ok(plugin_skills) =
            scan_skills_dir(&skills_subdir, &source, scope, ORIGIN_KERVAN).await
        {
            skills.extend(plugin_skills);
        }
    }
    Ok(skills)
}

/// Scan a single skills directory for skill files.
///
/// `origin` tags the scan convention: [`ORIGIN_KERVAN`] for client-native
/// roots (and plugin roots), [`ORIGIN_AGENTS`] for cross-client `.agents`
/// roots (#322). Both layouts are scanned in every root: directory format
/// `skill-name/SKILL.md` (the agentskills.io convention) and kervan's
/// flat `skill-name.md` extension. Results are ordered deterministically —
/// by name, directory-format before flat on a same-name tie, then path —
/// so first-wins dedupe stays reproducible regardless of OS readdir order.
async fn scan_skills_dir(
    dir: &Path,
    source: &str,
    scope: Scope,
    origin: &str,
) -> Result<Vec<(SkillInfo, Scope)>, std::io::Error> {
    let mut skills = Vec::new();

    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let file_type = entry.file_type().await?;

        if file_type.is_dir() {
            // Directory format: skill-name/SKILL.md — the spec-canonical
            // layout. #323 lenient validation applies here (the table in
            // this file's header docs): no/unparsable frontmatter or a
            // missing/empty description SKIPS the entry with one diagnostic
            // line; name problems only WARN.
            let skill_file = path.join("SKILL.md");
            if skill_file.exists() {
                let dirname = entry.file_name().to_string_lossy().to_string();
                let (fm_name, fm_description, had_frontmatter) =
                    read_skill_frontmatter(&skill_file).await;
                let Some(raw_description) = fm_description else {
                    if had_frontmatter {
                        eprintln!(
                            "kervan skills: skipping skill '{dirname}' ({}): missing or empty frontmatter description",
                            skill_file.display()
                        );
                    } else {
                        eprintln!(
                            "kervan skills: skipping skill '{dirname}' ({}): no parseable frontmatter",
                            skill_file.display()
                        );
                    }
                    continue;
                };
                let description = frontmatter::clamp_description(&raw_description);
                let name = resolve_dir_skill_name(
                    fm_name.as_deref(),
                    &dirname,
                    &skill_file.to_string_lossy(),
                );
                skills.push((
                    SkillInfo {
                        name,
                        path: skill_file.to_string_lossy().to_string(),
                        source: source.to_string(),
                        description: Some(description),
                        origin: origin.to_string(),
                    },
                    scope,
                ));
            }
        } else if file_type.is_file() {
            // File format: skill-name.md (kervan-native legacy). #323 keeps
            // the legacy fallback for this layout: frontmatter description
            // or body/heading fallback; a missing description still renders
            // as "(no description)" in the catalog.
            let name_os = entry.file_name();
            let name_str = name_os.to_string_lossy();
            if name_str.ends_with(".md") && name_str != "README.md" {
                let name = name_str.trim_end_matches(".md").to_string();
                let description = read_flat_skill_description(&path)
                    .await
                    .map(|raw| frontmatter::clamp_description(&raw));
                skills.push((
                    SkillInfo {
                        name,
                        path: path.to_string_lossy().to_string(),
                        source: source.to_string(),
                        description,
                        origin: origin.to_string(),
                    },
                    scope,
                ));
            }
        }
    }

    skills.sort_by(|a, b| {
        // `true` sorts after `false`, so reversing the comparison puts
        // directory-format entries (the spec-canonical layout) first on a
        // same-name tie within one root.
        let is_dir_format = |s: &(SkillInfo, Scope)| s.0.path.ends_with("SKILL.md");
        a.0.name
            .cmp(&b.0.name)
            .then(is_dir_format(b).cmp(&is_dir_format(a)))
            .then_with(|| a.0.path.cmp(&b.0.path))
    });

    Ok(skills)
}

/// Read + parse a directory-format skill's frontmatter (#323). Returns
/// `(name, description, had_frontmatter)`: `name`/`description` are the
/// frontmatter fields (`None` when absent or empty); `had_frontmatter`
/// distinguishes "no/unparsable frontmatter" from "frontmatter without a
/// description" so the diagnostic names the right problem. Unreadable or
/// non-UTF-8 files report no frontmatter.
async fn read_skill_frontmatter(path: &Path) -> (Option<String>, Option<String>, bool) {
    let Ok(content) = fs::read_to_string(path).await else {
        return (None, None, false);
    };
    let (Some(yaml), _) = frontmatter::split_frontmatter(&content) else {
        return (None, None, false);
    };
    let fm = frontmatter::parse_lenient(&yaml);
    (fm.name, fm.description, true)
}

/// Resolve the catalog name of a directory-format skill (#323, per the
/// issue): the frontmatter `name` is PREFERRED over the directory name;
/// a mismatch or a spec-charset violation (invalid chars / >64) only
/// produces a one-line warning — the skill still loads under the
/// frontmatter name. The dirname fallback fires ONLY when the frontmatter
/// name is absent or wholly unusable (empty/whitespace), which keeps
/// description-only fixtures (the repo's own `test_skill_list` style)
/// loading under their directory name.
fn resolve_dir_skill_name(fm_name: Option<&str>, dirname: &str, display_path: &str) -> String {
    let Some(candidate) = fm_name.map(str::trim).filter(|n| !n.is_empty()) else {
        return dirname.to_string();
    };
    if !frontmatter::is_valid_skill_name(candidate) {
        eprintln!(
            "kervan skills: '{}' frontmatter name '{}' violates the name spec (1-64 chars, lowercase alnum + hyphens, no lead/trail/double hyphen); loading anyway",
            display_path, candidate
        );
    } else if candidate != dirname {
        eprintln!(
            "kervan skills: '{}' frontmatter name '{}' does not match directory name '{}'; loading anyway as '{}'",
            display_path, candidate, dirname, candidate
        );
    }
    candidate.to_string()
}

/// Legacy description reader for FLAT skill files (`name.md`, kept for the
/// kervan-native layout per the #323 lenient table): frontmatter
/// description when one parses out, else the first non-frontmatter body
/// line / heading, truncated. Returns `None` when neither exists (the
/// catalog then renders the flat entry as "(no description)").
async fn read_flat_skill_description(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).await.ok()?;
    let mut in_frontmatter = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            in_frontmatter = !in_frontmatter;
            continue;
        }
        if in_frontmatter {
            // Check for "description:" in frontmatter
            if let Some(desc) = trimmed.strip_prefix("description:") {
                let desc = desc.trim().trim_matches('"').trim_matches('\'');
                if !desc.is_empty() {
                    return Some(desc.to_string());
                }
            }
            continue;
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            return Some(trimmed.chars().take(120).collect());
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            return Some(heading.trim().chars().take(120).collect());
        }
    }
    None
}

fn dirs_path() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

/// Load skill list (names + descriptions only) into system prompt.
/// Full skill content is loaded on demand via the Skill tool.
/// Returns None if no skills are found.
pub async fn load_skills_for_prompt(cwd: &Path) -> Option<String> {
    load_skills_for_prompt_gated(cwd, None).await
}

/// Trust-gated variant of [`load_skills_for_prompt`] (#321): project-scope
/// skills from an untrusted workspace are hidden when the gate is enabled,
/// and audited in shadow mode. See [`discover_skills_gated`].
pub async fn load_skills_for_prompt_gated(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
) -> Option<String> {
    load_skills_for_prompt_gated_with_home(cwd, gate, dirs_path().as_deref()).await
}

/// [`load_skills_for_prompt_gated`] with an explicit user home — test seam
/// mirroring [`discover_skills_scoped_with_home`]: pins what the prompt
/// advertises hermetically, independent of the machine's real `HOME`
/// (#322 — a real `~/.agents` skill whose description mentions "SKILL.md"
/// made blanket prompt assertions environment-coupled).
pub(crate) async fn load_skills_for_prompt_gated_with_home(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    home: Option<&Path>,
) -> Option<String> {
    let skills = discover_skills_gated_with_home(cwd, gate, home).await;
    if skills.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("# Loaded Skills\n\nThe following skills are available. Their full instructions can be loaded with the Skill tool when needed.\n".to_string());

    for skill in &skills {
        let desc = skill.description.as_deref().unwrap_or("(no description)");
        lines.push(format!("- **{}** [{}]: {}", skill.name, skill.source, desc));
    }

    lines.push(format!("\nUse `Skill(skill: \"<name>\")` to load a skill's full instructions. Use `Skill(skill: \"__list__\")` to refresh this list. ({})", skills.len()));

    Some(lines.join("\n"))
}

/// Lean variant of [`load_skills_for_prompt`] for team sub-agents (#141):
/// one line per skill — `- {name} ({source})` — with NO descriptions, so a
/// large skill library stops costing a paragraph of tokens per sub-agent
/// turn. Full instructions remain one Skill tool call away.
/// Returns None if no skills are found.
pub async fn load_skills_for_prompt_lean(cwd: &Path) -> Option<String> {
    load_skills_for_prompt_lean_gated(cwd, None).await
}

/// Trust-gated lean variant of [`load_skills_for_prompt_lean`] (#321).
/// See [`discover_skills_gated`] for the gating semantics.
pub async fn load_skills_for_prompt_lean_gated(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
) -> Option<String> {
    let skills = discover_skills_gated(cwd, gate).await;
    if skills.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("# Skills (names only) — load with Skill tool when needed.\n".to_string());

    for skill in &skills {
        lines.push(format!("- {} ({})", skill.name, skill.source));
    }

    lines.push(format!("\nUse `Skill(skill: \"<name>\")` to load a skill's full instructions. Use `Skill(skill: \"__list__\")` to refresh this list. ({})", skills.len()));

    Some(lines.join("\n"))
}

/// Sort scanned skills by name for deterministic output (prompt builders
/// and team sub-agents rely on stable, reproducible output). Kept in ONE
/// place so every caller (legacy and gated) sees identical ordering.
fn sort_by_name(mut skills: Vec<SkillInfo>) -> Vec<SkillInfo> {
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

#[cfg(test)]
mod lean_prompt_tests {
    use super::*;

    async fn write_skill(dir: &Path, name: &str, description: &str) {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let md = format!(
            "---\nname: {}\ndescription: {}\n---\n\n# {}\n\nBody.\n",
            name, description, name
        );
        tokio::fs::write(skill_dir.join("SKILL.md"), md)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn lean_prompt_is_names_only_deterministic_and_shorter() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path();
        write_skill(
            cwd,
            "alpha-skill",
            "Alpha does long-running things and explains them verbosely.",
        )
        .await;
        write_skill(
            cwd,
            "beta-skill",
            "Beta does other things with an equally verbose description.",
        )
        .await;

        let full = load_skills_for_prompt(cwd).await.expect("full prompt");
        let lean = load_skills_for_prompt_lean(cwd).await.expect("lean prompt");

        // Measurement output for the #141 PR body (includes the real
        // HOME skill set on this machine).
        println!("full skill prompt: {} chars", full.len());
        println!("lean skill prompt: {} chars", lean.len());

        // Zero descriptions; one `- name (source)` line per skill.
        for desc in ["Alpha does long-running things", "Beta does other things"] {
            assert!(!lean.contains(desc), "lean prompt leaked a description");
            assert!(full.contains(desc));
        }
        assert!(lean.contains("- alpha-skill (project)"));
        assert!(lean.contains("- beta-skill (project)"));
        assert!(!lean.contains("**"));

        // Deterministic order.
        assert!(lean.find("alpha-skill").unwrap() < lean.find("beta-skill").unwrap());

        // Strictly shorter over the same discovery set.
        assert!(lean.len() < full.len());
    }

    #[tokio::test]
    async fn no_skills_yields_none() {
        let tmp = tempfile::TempDir::new().unwrap();
        // HOME may contribute skills in a real environment; the None
        // contract only applies when discovery finds nothing at all.
        if discover_skills(tmp.path()).await.is_empty() {
            assert!(load_skills_for_prompt(tmp.path()).await.is_none());
            assert!(load_skills_for_prompt_lean(tmp.path()).await.is_none());
        }
    }
}
