use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::fs;

use super::frontmatter;
use super::UserHomes;
use crate::brand;
use crate::engine::trust::{self, TrustDecision, TrustGateConfig};
use crate::mesh::events_feed::FeedEvent;

/// A discovered skill
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
/// skills) is [`Scope::Project`], everything under the user roots
/// (`<KERVAN_HOME|$HOME/.kervan>/...` since #371, plus the legacy
/// `$HOME/.kervan/...` and `$HOME/.agents/...`) is [`Scope::User`] — never by
/// string-matching the serialized `source` field. User-scope skills come from
/// the operator's own home and are never gated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Project,
    User,
}

// ══════════════════════════════════════════════════════════════════════
// #333 — structured skill diagnostics
//
// Discovery has always reported skip/hide reasons to stderr only. In daemon
// mode there is no TTY, so an operator cannot answer "why is my skill not
// showing up?". These types are the machine-readable form of the diagnostic
// warnings logged via `log_lifecycle!`; discovery semantics are
// unchanged — this is a diagnostics-only refactor.
// ══════════════════════════════════════════════════════════════════════

/// Why a scanned skill entry did not end up in the catalog (#333). Mirrors
/// the pre-existing stderr diagnostics one-for-one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkipReason {
    /// Directory-format skill whose `SKILL.md` has no parseable frontmatter
    /// block (#323 lenient validation).
    NoFrontmatter,
    /// Frontmatter parsed but carries no (or an empty) `description`.
    MissingDescription,
    /// Lost the first-wins precedence race to an earlier scan root (#322);
    /// `by` is the winning entry's path.
    ShadowedByPrecedence { by: PathBuf },
    /// Project-scope skill hidden by a fail-closed workspace trust gate
    /// (#321); `workspace_sha` is the canonical workspace digest the gate
    /// keyed on.
    TrustHidden { workspace_sha: String },
}

impl SkipReason {
    /// Stable machine token for the reason class — the string used in JSON
    /// output, greps and dashboards (the `kind` tag for the parametrized
    /// variants).
    pub fn code(&self) -> &'static str {
        match self {
            SkipReason::NoFrontmatter => "no_frontmatter",
            SkipReason::MissingDescription => "missing_description",
            SkipReason::ShadowedByPrecedence { .. } => "shadowed_by_precedence",
            SkipReason::TrustHidden { .. } => "trust_hidden",
        }
    }
}

/// One entry that was scanned but not loaded, with the reason (#333).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedSkill {
    /// Path of the offending artifact: the `SKILL.md` for frontmatter
    /// problems, the shadowed/hidden skill's own file otherwise.
    pub path: PathBuf,
    /// Best-effort name of the entry as it *would* have loaded — the
    /// directory name for validation skips, the resolved skill name for
    /// precedence/trust skips.
    pub name_hint: Option<String>,
    pub reason: SkipReason,
}

/// One directory that the scan pipeline read (#333). Recorded even when the
/// directory does not exist, so the operator sees the full precedence chain
/// and can tell "we never looked there" from "it was empty".
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanRoot {
    pub path: PathBuf,
    /// Catalog `source` tag for entries from this root: "project", "user",
    /// or "plugin:<name>".
    pub source: String,
    /// Scan-root convention: [`ORIGIN_KERVAN`] or [`ORIGIN_AGENTS`].
    pub origin: String,
    /// "project" | "user" — the trust scope entries from this root inherit.
    pub scope: String,
    /// Whether the directory existed at scan time.
    pub present: bool,
}

/// Full per-scan diagnostics snapshot (#333): which roots were scanned,
/// which skills loaded, and which entries were skipped and why.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SkillDiagnostics {
    pub cwd: PathBuf,
    pub roots: Vec<ScanRoot>,
    pub loaded: Vec<SkillInfo>,
    pub skipped: Vec<SkippedSkill>,
}

impl SkillDiagnostics {
    /// Innermost scan root containing `path`, if any — drives the per-root
    /// grouping of the `kervan skills status` view (and of its tests).
    pub fn root_for(&self, path: &Path) -> Option<&ScanRoot> {
        self.roots
            .iter()
            .filter(|root| path.starts_with(&root.path))
            .max_by_key(|root| root.path.as_os_str().len())
    }

    /// Number of skipped entries with the given reason class.
    pub fn count(&self, code: &str) -> usize {
        self.skipped
            .iter()
            .filter(|entry| entry.reason.code() == code)
            .count()
    }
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
    discover_skills_gated_with_homes(cwd, gate, &UserHomes::from_env()).await
}

/// [`discover_skills_gated`] with an explicit user home — test seam that
/// keeps user-scope prompt/catalog tests hermetic without process-global
/// `HOME` races (#322).
///
/// The injected `home` doubles as the base of the brand home (#371), i.e.
/// the `KERVAN_HOME`-unset shape, so the brand and legacy roots collapse
/// into one and the pre-#371 scan set is preserved. Test-only since #371:
/// production resolves through [`UserHomes::from_env`].
#[cfg(test)]
pub(crate) async fn discover_skills_gated_with_home(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    home: Option<&Path>,
) -> Vec<SkillInfo> {
    discover_skills_gated_with_homes(cwd, gate, &UserHomes::from_legacy_home(home)).await
}

/// [`discover_skills_gated`] with both user homes injected (#371): the brand
/// home (`KERVAN_HOME`) and the legacy `$HOME` base. Never reads the
/// environment, so brand-vs-legacy precedence is testable hermetically.
async fn discover_skills_gated_with_homes(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    homes: &UserHomes,
) -> Vec<SkillInfo> {
    // Single pipeline: the diagnostic collector IS the discovery path
    // (#333), so the reasons an operator sees can never drift from what
    // discovery actually did.
    discover_skills_diagnostic_with_homes(cwd, gate, homes)
        .await
        .loaded
}

/// Diagnostics-collecting skill discovery (#333): runs exactly the same
/// scan → first-wins dedupe → trust-gate pipeline as
/// [`discover_skills_gated`] and returns the loaded skills *plus* every
/// entry that was skipped or hidden, with a machine-readable reason.
///
/// This is the operator's answer to "why is my skill not showing up?" in
/// daemon mode, where the pipeline's stderr lines are invisible. Discovery
/// semantics are identical to [`discover_skills_gated`] — only the
/// reporting channel differs.
pub async fn discover_skills_diagnostic(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
) -> SkillDiagnostics {
    discover_skills_diagnostic_with_homes(cwd, gate, &UserHomes::from_env()).await
}

/// [`discover_skills_diagnostic`] with an explicit user home — test seam
/// matching the other `*_with_home` variants (#322): keeps diagnostics
/// assertions hermetic instead of coupled to the machine's real `HOME`.
/// Test-only since #371: production resolves through [`UserHomes::from_env`].
#[cfg(test)]
pub(crate) async fn discover_skills_diagnostic_with_home(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    home: Option<&Path>,
) -> SkillDiagnostics {
    discover_skills_diagnostic_with_homes(cwd, gate, &UserHomes::from_legacy_home(home)).await
}

/// Diagnostics-collecting discovery with both user homes injected (#371) —
/// the single implementation every public entry point funnels through.
pub(crate) async fn discover_skills_diagnostic_with_homes(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    homes: &UserHomes,
) -> SkillDiagnostics {
    let mut diag = SkillDiagnostics {
        cwd: cwd.to_path_buf(),
        ..Default::default()
    };
    // #460 finding 3: shadow mode (gate off) + untrusted workspace =>
    // user scope wins name collisions during dedupe.
    let shadow_untrusted = gate
        .map(|g| {
            !g.enabled
                && matches!(
                    trust::lookup(&g.trusted_workspaces, cwd),
                    TrustDecision::Untrusted { .. },
                )
        })
        .unwrap_or(false);
    let scoped = scan_scoped_with_homes(cwd, homes, &mut diag, shadow_untrusted).await;
    let (skills, events) = match gate {
        Some(gate) => apply_project_trust_gate_diagnostic(scoped, gate, cwd, &mut diag.skipped),
        None => (
            scoped.into_iter().map(|(skill, _)| skill).collect(),
            Vec::new(),
        ),
    };
    for event in events {
        // Explicit-feed-less emission: the process-global feed (a no-op
        // until the bootstrap installs it, so library tests stay hermetic).
        trust::emit_to(None, event);
    }
    diag.loaded = sort_by_name(skills);
    diag
}

/// [`discover_skills_scoped_with_home`] with an explicit user home — test seam that
/// keeps user-scope tests hermetic without process-global `HOME` races.
/// Test-only since #371: production resolves through [`UserHomes::from_env`].
#[cfg(test)]
pub(crate) async fn discover_skills_scoped_with_home(
    cwd: &Path,
    home: Option<&Path>,
) -> Vec<(SkillInfo, Scope)> {
    discover_skills_scoped_with_homes(cwd, &UserHomes::from_legacy_home(home)).await
}

/// Scoped discovery with both user homes injected (#371).
pub(crate) async fn discover_skills_scoped_with_homes(
    cwd: &Path,
    homes: &UserHomes,
) -> Vec<(SkillInfo, Scope)> {
    // Diagnostics are collected on every scan (#333) and simply dropped
    // here — one pipeline, so collected reasons can never drift from the
    // scan that produced the catalog.
    let mut diag = SkillDiagnostics::default();
    scan_scoped_with_homes(cwd, homes, &mut diag, false).await
}

/// Outcome of resolving a skill by name against the workspace roots and trust gate (#351).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillResolution {
    /// Found and allowed by policy.
    Active(SkillInfo),
    /// Found in project scope, but hidden because the workspace is untrusted and
    /// the gate is enabled (fail-closed).
    BlockedByTrustGate {
        skill: SkillInfo,
        canonical_workspace: String,
        workspace_sha: String,
    },
}

/// Resolve a single skill by name against the workspace scan roots and trust gate (#351).
///
/// Follows documented precedence (project/.kervan > project/.agents > brand home
/// `<KERVAN_HOME|~/.kervan>/skills` > legacy `~/.kervan/skills` > `~/.agents` > plugins).
/// Returns `Some(SkillResolution::Active(skill))` if visible,
/// `Some(SkillResolution::BlockedByTrustGate { .. })` if present in Project scope but hidden
/// by an enabled trust gate on an untrusted workspace, and `None` if not found.
pub async fn resolve_skill(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    name: &str,
) -> Option<SkillResolution> {
    resolve_skill_with_homes(cwd, &UserHomes::from_env(), gate, name).await
}

/// Hermetic seam for [`resolve_skill`]: injects `home` directory (#351).
/// `home` doubles as the brand-home base (#371), i.e. the
/// `KERVAN_HOME`-unset shape.
pub async fn resolve_skill_with_home(
    cwd: &Path,
    home: Option<&Path>,
    gate: Option<&TrustGateConfig>,
    name: &str,
) -> Option<SkillResolution> {
    resolve_skill_with_homes(cwd, &UserHomes::from_legacy_home(home), gate, name).await
}

/// [`resolve_skill`] with both user homes injected (#371).
async fn resolve_skill_with_homes(
    cwd: &Path,
    homes: &UserHomes,
    gate: Option<&TrustGateConfig>,
    name: &str,
) -> Option<SkillResolution> {
    let name = name.trim_start_matches('/');
    if name.is_empty() || name.contains("..") || name.contains('/') || name.contains('\\') {
        return None;
    }

    let scoped = discover_skills_scoped_with_homes(cwd, homes).await;
    let (skill, scope) = scoped.into_iter().find(|(s, _)| s.name == name)?;

    if scope == Scope::Project {
        if let Some(gate_cfg) = gate {
            if gate_cfg.enabled
                && matches!(
                    trust::lookup(&gate_cfg.trusted_workspaces, cwd),
                    TrustDecision::Untrusted { .. }
                )
            {
                let canonical = trust::canonicalize(cwd);
                let canonical_str = trust::sanitize_display(&canonical.to_string_lossy());
                let sha = trust::path_sha256(&canonical);
                return Some(SkillResolution::BlockedByTrustGate {
                    skill,
                    canonical_workspace: canonical_str,
                    workspace_sha: sha,
                });
            }
        }
    }

    Some(SkillResolution::Active(skill))
}

/// Record a scan root in the diagnostics snapshot (#333) before scanning
/// it, so the operator-facing view documents the precedence chain even
/// when a root is absent or empty.
async fn scan_root(
    dir: &Path,
    source: &str,
    scope: Scope,
    origin: &str,
    diag: &mut SkillDiagnostics,
) -> Vec<(SkillInfo, Scope)> {
    diag.roots.push(ScanRoot {
        path: dir.to_path_buf(),
        source: source.to_string(),
        origin: origin.to_string(),
        scope: scope_label(scope).to_string(),
        present: dir.is_dir(),
    });
    // An unreadable root is an empty root — unchanged behavior.
    scan_skills_dir(dir, source, scope, origin, diag)
        .await
        .unwrap_or_default()
}

fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Project => "project",
        Scope::User => "user",
    }
}

/// Shared scan body: personal roots in precedence order, first-wins dedupe,
/// then plugin roots (no dedupe). Every skipped entry is appended to
/// `diag.skipped` (#333).
///
/// User scope honours the brand home (#371): the brand roots
/// ([`UserHomes::kervan_roots`] — `<KERVAN_HOME|~/.kervan>`) are scanned
/// BEFORE the legacy `$HOME`-derived ones, and the legacy `~/.kervan` root is
/// dropped when it resolves to the same directory (the `KERVAN_HOME`-unset
/// case), so nothing is scanned twice.
async fn scan_scoped_with_homes(
    cwd: &Path,
    homes: &UserHomes,
    diag: &mut SkillDiagnostics,
    prefer_user_scope: bool,
) -> Vec<(SkillInfo, Scope)> {
    // Personal roots, in the documented precedence order (#322 + #371):
    // project scope beats user scope; within a scope the client-native
    // `.kervan` root beats the cross-client `.agents` root, and within user
    // scope the brand home beats the legacy `$HOME/.kervan` root. Same-name
    // skills in later roots shadow — resolved by first-wins dedupe below.
    let mut personal: Vec<(SkillInfo, Scope)> = Vec::new();

    // Project native: <cwd>/.kervan/skills/
    personal.extend(
        scan_root(
            &cwd.join(".kervan").join("skills"),
            "project",
            Scope::Project,
            ORIGIN_KERVAN,
            diag,
        )
        .await,
    );

    // Project cross-client: <cwd>/.agents/skills/
    personal.extend(
        scan_root(
            &cwd.join(".agents").join("skills"),
            "project",
            Scope::Project,
            ORIGIN_AGENTS,
            diag,
        )
        .await,
    );

    // User scope (#371): brand home root first, then the legacy
    // `$HOME/.kervan` root when it is a different directory. The legacy root
    // is still recorded as a `ScanRoot` below (via `scan_root`), so
    // `kervan skills status` shows the compat root in the precedence chain.
    let user_roots = homes.kervan_roots();
    for root in &user_roots {
        if root.legacy {
            // ONE advisory line, and only when there is actually something in
            // the legacy root that the operator should move.
            if let Some(brand_root) = user_roots.iter().find(|r| !r.legacy) {
                if root.path.join("skills").is_dir() {
                    crate::log_lifecycle!(
                        info,
                        "{}",
                        legacy_root_advisory(&root.path, &brand_root.path)
                    );
                }
            }
        }
        // User native: <brand home>/skills or ~/.kervan/skills
        let skills_dir = root.path.join("skills");
        let mut scanned = scan_root(&skills_dir, "user", Scope::User, ORIGIN_KERVAN, diag).await;
        if !root.legacy {
            // #372: entries the bundled-skill installer placed here (and that
            // the marker still claims) report `builtin` instead of `user`.
            // Brand home only — the legacy root predates the marker.
            tag_bundled_provenance(&mut scanned, &skills_dir);
        }
        personal.extend(scanned);
    }

    // User cross-client: ~/.agents/skills/ — legacy `$HOME`-derived only (the
    // cross-client convention has no brand-home equivalent).
    if let Some(legacy_home) = &homes.legacy {
        personal.extend(
            scan_root(
                &legacy_home.join(".agents").join("skills"),
                "user",
                Scope::User,
                ORIGIN_AGENTS,
                diag,
            )
            .await,
        );
    }

    // First-wins dedupe across the personal roots ONLY (#322): a
    // same-name skill from a later root is dropped with a shadow warning.
    // #460 finding 3: while the trust gate is OFF and the workspace is
    // untrusted, an untrusted workspace's project skill must not silently
    // replace a same-named USER skill — the caller flips the order so user
    // scope wins the dedupe (each dropped project entry keeps a shadow
    // diagnostic naming the user entry that kept the slot).
    if prefer_user_scope {
        let (users, projects): (Vec<_>, Vec<_>) = personal
            .into_iter()
            .partition(|(_, scope)| *scope == Scope::User);
        personal = users;
        personal.extend(projects);
    }
    let mut skills = dedupe_personal_first_wins(personal, &mut diag.skipped);

    // Plugin skills — order and no-dedupe behavior unchanged: a plugin
    // entry never shadows and is never shadowed, so consumers relying on
    // per-plugin listings keep seeing every entry (#322 compat). User
    // plugins follow the same brand-home-first rule as the skill roots
    // (#371), deduped so the `KERVAN_HOME`-unset case scans exactly once.
    for root in &user_roots {
        skills.extend(scan_plugin_skills(&root.path.join("plugins"), Scope::User, diag).await);
    }
    let project_plugins = cwd.join(".kervan").join("plugins");
    skills.extend(scan_plugin_skills(&project_plugins, Scope::Project, diag).await);

    skills
}

/// ONE-line advisory emitted when the legacy `$HOME/.kervan` root is scanned
/// alongside a DIFFERENT brand home (#371): names the legacy root and
/// recommends the move. Pure so the wording is pinned by a test without
/// capturing stderr; the same fact is visible structurally as the legacy
/// [`ScanRoot`] entry in [`SkillDiagnostics::roots`].
pub(crate) fn legacy_root_advisory(legacy_root: &Path, brand_root: &Path) -> String {
    format!(
        "kervan skills: legacy user root {} is still scanned (after the {} root {}); move its skills to {} to converge",
        legacy_root.display(),
        brand::env("HOME"),
        brand_root.display(),
        brand_root.join("skills").display(),
    )
}

/// Stamp `source: builtin` on the entries the bundled-skill installer owns
/// (#372).
///
/// The marker (`<skills root>/.kervan-bundled.json`, written by
/// [`crate::skills_install`]) is the installer's own record of what it put in
/// the skills root, so an entry whose name is listed there is
/// installer-managed and everything else under the root is operator-authored.
/// Matching is by name — the same key the installer uses — with a fallback to
/// the on-disk entry name (`<dir>/SKILL.md` → `<dir>`, `<name>.md` → `<name>`)
/// for skills whose frontmatter `name` deliberately differs from their
/// directory name.
///
/// Fail-soft by design: an absent/unreadable/corrupt marker tags nothing, so a
/// damaged marker can only downgrade provenance to `user` — it can never
/// invent a `builtin` claim. Trust scope is left alone (bundled skills come
/// from the operator's own brand home and stay ungated).
fn tag_bundled_provenance(scanned: &mut [(SkillInfo, Scope)], skills_root: &Path) {
    if scanned.is_empty() {
        return;
    }
    let Some(marker) = crate::skills_install::read_marker_fail_soft(skills_root) else {
        return;
    };
    for (skill, _) in scanned.iter_mut() {
        let named = marker.skills.contains_key(&skill.name);
        let on_disk = on_disk_entry_name(Path::new(&skill.path))
            .is_some_and(|name| marker.skills.contains_key(&name));
        if named || on_disk {
            skill.source = crate::skills_install::SOURCE_BUILTIN.to_string();
        }
    }
}

/// Entry name a scanned skill occupies on disk: the parent directory for
/// directory-format skills (`<name>/SKILL.md`), the file stem otherwise
/// (`<name>.md`). Mirrors the installer's marker keys (#372).
pub(crate) fn on_disk_entry_name(path: &Path) -> Option<String> {
    if path.file_name()? == "SKILL.md" {
        return path
            .parent()?
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
    }
    path.file_stem()
        .map(|name| name.to_string_lossy().into_owned())
}

/// First-wins dedupe across the personal scan roots (#322). The scan
/// vector arrives in documented precedence order (project/.kervan →
/// project/.agents → ~/.kervan → ~/.agents), so the FIRST entry under a
/// final skill name is the precedence winner; later same-name entries are
/// dropped, each reported with a one-line shadow warning naming the
/// dropped path and recorded as a [`SkipReason::ShadowedByPrecedence`]
/// diagnostic naming the winner (#333). Plugin entries never enter this
/// function — they keep the historical no-dedupe behavior.
fn dedupe_personal_first_wins(
    scoped: Vec<(SkillInfo, Scope)>,
    skipped: &mut Vec<SkippedSkill>,
) -> Vec<(SkillInfo, Scope)> {
    let (kept, shadowed) = partition_first_wins(scoped);
    // Winning path per skill name, for the "shadowed by X" diagnostic.
    let winners: std::collections::HashMap<&str, &str> = kept
        .iter()
        .map(|(skill, _)| (skill.name.as_str(), skill.path.as_str()))
        .collect();
    for skill in &shadowed {
        crate::log_lifecycle!(
            warn,
            "kervan skills: '{}' from {} is shadowed by an earlier scan root (precedence: project/.kervan > project/.agents > brand home <KERVAN_HOME|~/.kervan>/skills > legacy ~/.kervan/skills > ~/.agents/skills); dropped {}",
            skill.name, skill.source, skill.path
        );
        let by = winners
            .get(skill.name.as_str())
            .map(PathBuf::from)
            .unwrap_or_default();
        skipped.push(SkippedSkill {
            path: PathBuf::from(&skill.path),
            name_hint: Some(skill.name.clone()),
            reason: SkipReason::ShadowedByPrecedence { by },
        });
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
#[cfg(test)]
pub(crate) fn apply_project_trust_gate(
    scoped: Vec<(SkillInfo, Scope)>,
    gate: &TrustGateConfig,
    cwd: &Path,
) -> (Vec<SkillInfo>, Vec<FeedEvent>) {
    // Diagnostics-free wrapper: the collector in
    // [`apply_project_trust_gate_diagnostic`] is the single implementation.
    apply_project_trust_gate_diagnostic(scoped, gate, cwd, &mut Vec::new())
}

/// Diagnostics-collecting form of [`apply_project_trust_gate`] (#333):
/// every project-scope skill hidden by a fail-closed gate is appended to
/// `skipped` as a [`SkipReason::TrustHidden`] entry, independent of the
/// process-global audit-once dedupe (which governs FEED records, not the
/// operator view). Trust semantics are byte-identical.
pub(crate) fn apply_project_trust_gate_diagnostic(
    scoped: Vec<(SkillInfo, Scope)>,
    gate: &TrustGateConfig,
    cwd: &Path,
    skipped: &mut Vec<SkippedSkill>,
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
                // #333: the operator-facing record of the hide. Deliberately
                // OUTSIDE the audit-once guard — a repeat scan must still
                // explain the absence, even though the feed record is
                // deduped.
                skipped.push(SkippedSkill {
                    path: PathBuf::from(&skill.path),
                    name_hint: Some(skill.name.clone()),
                    reason: SkipReason::TrustHidden {
                        workspace_sha: sha.clone(),
                    },
                });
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
    diag: &mut SkillDiagnostics,
) -> Vec<(SkillInfo, Scope)> {
    let mut skills = Vec::new();
    let Ok(mut entries) = fs::read_dir(plugins_dir).await else {
        // Unreadable/missing plugin dir: no plugin skills — unchanged.
        return skills;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !matches!(entry.file_type().await, Ok(t) if t.is_dir()) {
            continue;
        }
        let plugin_name = entry.file_name().to_string_lossy().to_string();
        let skills_subdir = entry.path().join("skills");
        let source = format!("plugin:{}", plugin_name);
        skills.extend(scan_root(&skills_subdir, &source, scope, ORIGIN_KERVAN, diag).await);
    }
    skills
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
/// Skipped entries are appended to `diag.skipped` (#333) alongside the
/// existing stderr diagnostic — collection never changes what loads.
async fn scan_skills_dir(
    dir: &Path,
    source: &str,
    scope: Scope,
    origin: &str,
    diag: &mut SkillDiagnostics,
) -> Result<Vec<(SkillInfo, Scope)>, std::io::Error> {
    let mut skills = Vec::new();

    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        // Hidden entries are never skills (#372): the bundled installer keeps
        // its bookkeeping there (`.kervan-bundled.json`,
        // `.bundled-backup/<ts>/<name>`), and dot-prefixed editor droppings
        // must not turn into catalog entries.
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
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
                    // #333: the same reason the stderr line carries, in
                    // machine-readable form — collected, not re-derived.
                    let reason = if had_frontmatter {
                        crate::log_lifecycle!(
                            warn,
                            "kervan skills: skipping skill '{dirname}' ({}): missing or empty frontmatter description",
                            skill_file.display()
                        );
                        SkipReason::MissingDescription
                    } else {
                        crate::log_lifecycle!(
                            warn,
                            "kervan skills: skipping skill '{dirname}' ({}): no parseable frontmatter",
                            skill_file.display()
                        );
                        SkipReason::NoFrontmatter
                    };
                    diag.skipped.push(SkippedSkill {
                        path: skill_file.clone(),
                        name_hint: Some(dirname.clone()),
                        reason,
                    });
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
    let Ok(content) = super::read_bounded_text(path).await else {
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
///
/// Namespaced names (#386) compare against the directory with `::`
/// normalised to `-`, so a plugin skill in its matching directory is silent.
fn resolve_dir_skill_name(fm_name: Option<&str>, dirname: &str, display_path: &str) -> String {
    let Some(candidate) = fm_name.map(str::trim).filter(|n| !n.is_empty()) else {
        return dirname.to_string();
    };
    if let Some(diagnostic) = dir_skill_name_diagnostic(candidate, dirname, display_path) {
        crate::log_lifecycle!(warn, "{diagnostic}");
    }
    candidate.to_string()
}

/// Diagnostic for a directory-format skill whose frontmatter `name` disagrees
/// with the spec or with the directory. `None` means the load is silent.
///
/// Split out of [`resolve_dir_skill_name`] so the decision is testable without
/// capturing stderr, and so the two warning shapes stay distinguishable:
/// spec violation vs dirname mismatch.
pub(super) fn dir_skill_name_diagnostic(
    candidate: &str,
    dirname: &str,
    display_path: &str,
) -> Option<String> {
    if !frontmatter::is_valid_skill_name(candidate) {
        return Some(format!(
            "kervan skills: '{}' frontmatter name '{}' violates the name spec (1-64 chars, lowercase alnum + hyphens, optional 'ns::' prefix, no lead/trail/double hyphen); loading anyway",
            display_path, candidate
        ));
    }
    // A namespaced name maps onto its plugin's directory shape (#386):
    // `stitch::extract-design-md` lives in `stitch-extract-design-md`, so the
    // separator is normalised away before the mismatch check. Genuine
    // mismatches still warn.
    if normalise_namespaced_name(candidate) != dirname {
        return Some(format!(
            "kervan skills: '{}' frontmatter name '{}' does not match directory name '{}'; loading anyway as '{}'",
            display_path, candidate, dirname, candidate
        ));
    }
    None
}

/// `ns::leaf` → `ns-leaf`, the directory-naming convention plugin installers
/// use for namespaced skills (#386).
fn normalise_namespaced_name(name: &str) -> String {
    name.replace("::", "-")
}

/// Legacy description reader for FLAT skill files (`name.md`, kept for the
/// kervan-native layout per the #323 lenient table): frontmatter
/// description when one parses out, else the first non-frontmatter body
/// line / heading, truncated. Returns `None` when neither exists (the
/// catalog then renders the flat entry as "(no description)").
async fn read_flat_skill_description(path: &Path) -> Option<String> {
    let content = super::read_bounded_text(path).await.ok()?;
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
    load_skills_for_prompt_gated_with_homes(cwd, gate, &UserHomes::from_env()).await
}

/// [`load_skills_for_prompt_gated`] with an explicit user home — test seam
/// mirroring [`discover_skills_scoped_with_home`]: pins what the prompt
/// advertises hermetically, independent of the machine's real `HOME`
/// (#322 — a real `~/.agents` skill whose description mentions "SKILL.md"
/// made blanket prompt assertions environment-coupled). `home` doubles as
/// the brand-home base (#371), i.e. the `KERVAN_HOME`-unset shape.
/// Test-only since #371: production resolves through [`UserHomes::from_env`].
#[cfg(test)]
pub(crate) async fn load_skills_for_prompt_gated_with_home(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    home: Option<&Path>,
) -> Option<String> {
    load_skills_for_prompt_gated_with_homes(cwd, gate, &UserHomes::from_legacy_home(home)).await
}

/// [`load_skills_for_prompt_gated`] with both user homes injected (#371).
async fn load_skills_for_prompt_gated_with_homes(
    cwd: &Path,
    gate: Option<&TrustGateConfig>,
    homes: &UserHomes,
) -> Option<String> {
    let skills = discover_skills_gated_with_homes(cwd, gate, homes).await;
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
    load_skills_for_prompt_lean_gated_with_homes(cwd, &UserHomes::from_env(), gate).await
}

/// Hermetic variant of [`load_skills_for_prompt_lean_gated`] (#351).
/// `home` doubles as the brand-home base (#371), i.e. the
/// `KERVAN_HOME`-unset shape.
pub async fn load_skills_for_prompt_lean_gated_with_home(
    cwd: &Path,
    home: Option<&Path>,
    gate: Option<&TrustGateConfig>,
) -> Option<String> {
    load_skills_for_prompt_lean_gated_with_homes(cwd, &UserHomes::from_legacy_home(home), gate)
        .await
}

/// [`load_skills_for_prompt_lean_gated`] with both user homes injected (#371).
async fn load_skills_for_prompt_lean_gated_with_homes(
    cwd: &Path,
    homes: &UserHomes,
    gate: Option<&TrustGateConfig>,
) -> Option<String> {
    let skills = discover_skills_gated_with_homes(cwd, gate, homes).await;
    if skills.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("# Skills (names only) — load with Skill tool when needed.\n".to_string());

    for skill in &skills {
        lines.push(format!("- {} ({})", skill.name, skill.source));
    }

    lines.push(format!(
        "\nUse `Skill(skill: \"<name>\")` to load a skill's full instructions. Use `Skill(skill: \"__list__\")` to refresh this list. ({})",
        skills.len()
    ));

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
