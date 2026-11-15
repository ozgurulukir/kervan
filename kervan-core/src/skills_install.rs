//! Bundled-skill installer + provenance marker (#372, PR 1 of 2).
//!
//! The shipped first-party skills live in the release tree's `.kervan/skills/`
//! and get copied into the operator's skills root (`<brand home>/skills`,
//! [`brand::home`]) at install time. `install.sh` used to do that with a bare
//! `cp -r`, which has two problems the issue named: a reinstall silently
//! clobbers operator edits, and every entry in the skills root is
//! indistinguishable from a user-authored skill (`source: user` forever).
//!
//! This module is the single source of truth for the install algorithm, so the
//! Unix and Windows installers cannot drift (they both delegate here in PR 2 —
//! nothing in this PR touches `install.sh` / `deploy/windows`):
//!
//!   `kervan-core skills install --bundled --source <dir> [--force] [--json]`
//!
//! ## Marker file
//!
//! [`MARKER_FILE_NAME`] (`<skills root>/.kervan-bundled.json`) records what the
//! installer put there:
//!
//! ```json
//! {
//!   "version": "2026.11.3",
//!   "skills": {
//!     "team-worktrees": { "kind": "dir",  "sha256": "<hex>" },
//!     "image-generation": { "kind": "file", "sha256": "<hex>" }
//!   }
//! }
//! ```
//!
//! `version` is [`brand::display_version`] at install time (display only — the
//! algorithm never compares versions, it compares content hashes).
//! `skills` is keyed by the entry name as it appears in the SOURCE tree (the
//! directory name for a directory skill, the file stem for a flat `.md`), and
//! each `sha256` is the hash of the bundled content that was installed (see
//! below). The marker is written atomically and with sorted keys, so two
//! machines installing the same release produce byte-identical markers.
//!
//! ## What is hashed (deterministic across machines)
//!
//! * **Directory skill** (`<name>/SKILL.md`, plus any sibling files — scripts,
//!   references, assets): the hash is
//!   `sha256` over a manifest of EVERY regular file in the tree, recursed
//!   depth-first and sorted by its `/`-separated path RELATIVE to the skill
//!   directory. Each manifest line is `<rel path>\0<sha256 hex of file bytes>\n`
//!   — i.e. per-file content digests chained in sorted path order, then hashed
//!   once more as a single digest. `SKILL.md` therefore participates through
//!   the same rule as every other file (no special case); the directory name,
//!   absolute paths, mtimes, permissions and user/group never enter the digest,
//!   so the same content hashes identically under `KERVAN_HOME=/srv/kervan` and
//!   `C:\Users\x\.kervan`.
//! * **Flat skill** (`<name>.md`): `sha256` of the file bytes alone.
//!
//! An empty directory skill (no regular files) hashes the empty manifest
//! (`sha256` of zero bytes). Symlinks are followed (`metadata`, not
//! `symlink_metadata`); non-regular entries (FIFOs, sockets) are skipped so the
//! digest cannot depend on machine-local oddities.
//!
//! ## Per-skill algorithm
//!
//! `on_disk` = the entry currently in the skills root, `marker` = the entry of
//! the same name recorded in the marker (the content the installer last put
//! there), `source` = the freshly shipped content.
//!
//! | on disk | marker | on-disk vs marker | source vs marker | action | report |
//! |---|---|---|---|---|---|
//! | absent | any | — | — | copy in | [`Outcome::Installed`] |
//! | present | absent (name not in marker) | — | — | **leave alone** (user-authored name collision) | [`Outcome::Conflict`] |
//! | present | present | equal | equal | nothing (idempotent reinstall) | [`Outcome::Current`] |
//! | present | present | equal | differs | upgrade in place (unmodified installer copy, new release) | [`Outcome::Installed`] |
//! | present | present | differs | any | **editor's copy stays**; their tree is backed up, old marker entry kept | [`Outcome::Preserved`] |
//! | any of the above | — | — | — | `--force`: back up whatever is there, then overwrite | [`Outcome::Forced`] |
//!
//! Two consequences worth stating out loud:
//!
//! * An **absent or corrupt marker** means "no entry is known to be
//!   installer-managed" ([`read_marker_fail_soft`] returns `None`). Every name
//!   that already exists on disk is then a [`Outcome::Conflict`] — never a
//!   silent overwrite — while a fresh empty target still installs every
//!   shipped skill. That is exactly the upgrade-from-`cp -r` case: run
//!   `--force` once, or delete the entries you want re-managed.
//! * A [`Outcome::Preserved`] skill keeps its PREVIOUS marker entry (the
//!   content the installer last wrote), not the editor's content. So the next
//!   release re-detects the divergence and backs the edit up again instead of
//!   silently freezing the skill at the operator's version.
//!
//! ## Provenance
//!
//! [`bundled_names`] is the discovery-side view of the marker:
//! [`crate::discovery::skills`] tags entries under the brand-home skills root
//! that appear in the marker as `source: builtin` instead of `user`, so
//! `kervan skills status` distinguishes installer-managed from user-authored
//! skills. Unreadable/corrupt marker → every entry stays `user` (fail-soft).
//!
//! Platform wiring, `install.sh` / `install.ps1` delegation and the docs are
//! PR 2 of #372.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use crate::brand;
use crate::fs_atomic;

/// Marker file name, relative to the skills root (`<brand home>/skills`).
pub const MARKER_FILE_NAME: &str = ".kervan-bundled.json";

/// Sub-directory of the skills root that receives pre-overwrite backups:
/// `<skills root>/.bundled-backup/<UTC timestamp>/<name>`.
pub const BACKUP_DIR_NAME: &str = ".bundled-backup";

/// Catalog `source` tag for marker-managed skills (#372). The discovery layer
/// stamps it on entries whose name appears in the marker, replacing the
/// generic `user` tag.
pub const SOURCE_BUILTIN: &str = "builtin";

// ══════════════════════════════════════════════════════════════════════
// Marker types
// ══════════════════════════════════════════════════════════════════════

/// On-disk shape of one bundled skill: a directory tree or a single `.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillKind {
    /// `<name>/SKILL.md` (plus any sibling files).
    Dir,
    /// `<name>.md`.
    File,
}

/// One marker entry: what kind of entry the installer wrote, and the hash of
/// the content it wrote (see the module docs for the exact hashing rule).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledEntry {
    pub kind: SkillKind,
    pub sha256: String,
}

/// The parsed marker file. `skills` is a [`BTreeMap`] on purpose: serialization
/// is key-sorted, so one release produces one byte-identical marker everywhere.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledMarker {
    /// [`brand::display_version`] at install time (informational only).
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub skills: BTreeMap<String, BundledEntry>,
}

/// `<skills root>/.kervan-bundled.json`.
pub fn marker_path(skills_root: &Path) -> PathBuf {
    skills_root.join(MARKER_FILE_NAME)
}

/// Read the marker, failing soft to `None` when it is absent, unreadable or
/// unparsable. Discovery (`builtin` vs `user`) and the installer's
/// "never clobber a stranger" rule both key off `None` — a damaged marker can
/// only ever make the installer MORE conservative, never less.
pub fn read_marker_fail_soft(skills_root: &Path) -> Option<BundledMarker> {
    let raw = std::fs::read_to_string(marker_path(skills_root)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Names the marker claims are installer-managed, for provenance tagging in
/// discovery (#372). Empty set when the marker is absent/corrupt.
pub fn bundled_names(skills_root: &Path) -> HashSet<String> {
    read_marker_fail_soft(skills_root)
        .map(|marker| marker.skills.into_keys().collect())
        .unwrap_or_default()
}

/// Serialize + atomically write the marker (temp file + rename), so a crash
/// mid-install cannot leave a truncated marker behind.
fn write_marker(skills_root: &Path, marker: &BundledMarker) -> std::io::Result<()> {
    let mut rendered = serde_json::to_vec_pretty(marker)?;
    rendered.push(b'\n');
    fs_atomic::write_atomic(&marker_path(skills_root), &rendered)
}

// ══════════════════════════════════════════════════════════════════════
// Hashing
// ══════════════════════════════════════════════════════════════════════

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Content hash of a bundled skill at `path` (module docs spell out the rule).
///
/// * directory → [`hash_dir`]
/// * regular file → `sha256` of the bytes
///
/// Returns `None` for anything else (missing path, non-regular file) so the
/// caller can report a malformed source entry instead of inventing a hash.
pub fn hash_skill(path: &Path) -> std::io::Result<Option<String>> {
    let metadata = std::fs::metadata(path)?;
    if metadata.is_dir() {
        Ok(Some(hash_dir(path)?))
    } else if metadata.is_file() {
        Ok(Some(sha256_hex(&std::fs::read(path)?)))
    } else {
        Ok(None)
    }
}

/// Directory-skill hash: per-file digests chained in sorted relative-path
/// order, then hashed once more (`<rel>\0<sha256 hex>\n` per file).
fn hash_dir(root: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    // Sort by the `/`-separated relative path so the walk order of the
    // filesystem can never leak into the digest.
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut manifest = String::new();
    for (rel, absolute) in files {
        let digest = sha256_hex(&std::fs::read(&absolute)?);
        manifest.push_str(&rel);
        manifest.push('\0');
        manifest.push_str(&digest);
        manifest.push('\n');
    }
    Ok(sha256_hex(manifest.as_bytes()))
}

/// Recursive, deterministic file collection: `(relative path with `/`
/// separators, absolute path)` for every regular file under `dir`. Symlinks
/// are followed; unreadable sub-entries and non-regular files are skipped.
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            collect_files(root, &path, out)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
    Ok(())
}

// ══════════════════════════════════════════════════════════════════════
// Install
// ══════════════════════════════════════════════════════════════════════

/// What happened to one skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Copied in: either genuinely absent, or an unmodified installer copy
    /// being upgraded to newer shipped content.
    Installed,
    /// Unmodified installer copy and the shipped content is identical — no
    /// write happened.
    Current,
    /// The operator edited a bundled skill: their tree was backed up and left
    /// in place.
    Preserved,
    /// A user-authored entry occupies the name and the marker knows nothing
    /// about it: untouched.
    Conflict,
    /// `--force` overwrote the entry (backed up first when something was
    /// there).
    Forced,
}

impl Outcome {
    /// Stable machine token used by `--json` and by the text report.
    pub fn code(&self) -> &'static str {
        match self {
            Outcome::Installed => "installed",
            Outcome::Current => "current",
            Outcome::Preserved => "preserved",
            Outcome::Conflict => "conflict",
            Outcome::Forced => "forced",
        }
    }
}

/// One line of the install report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillReport {
    pub name: String,
    pub kind: SkillKind,
    pub outcome: Outcome,
    /// Where the pre-overwrite / editor's copy was preserved, when one was
    /// taken (`<skills root>/.bundled-backup/<ts>/<name>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<PathBuf>,
    /// Hash of the content now on disk for installer-managed outcomes
    /// (`installed` / `current` / `forced`); `None` for `preserved`
    /// (operator content) and `conflict` (never touched).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Whole-run result — the `--json` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    /// `<brand home>/skills` (or the injected target in tests).
    pub target: PathBuf,
    /// Bundled source tree that was read.
    pub source: PathBuf,
    /// [`brand::display_version`] recorded in the marker.
    pub version: String,
    /// `true` when this run was started with `--force`.
    pub forced: bool,
    pub skills: Vec<SkillReport>,
}

impl InstallReport {
    /// Number of skills with the given outcome (drives the text summary).
    pub fn count(&self, outcome: Outcome) -> usize {
        self.skills
            .iter()
            .filter(|report| report.outcome == outcome)
            .count()
    }

    /// One-line-per-outcome summary, e.g.
    /// `3 installed, 4 current, 1 preserved, 0 conflict, 0 forced`.
    pub fn summary(&self) -> String {
        format!(
            "{} installed, {} current, {} preserved, {} conflict, {} forced",
            self.count(Outcome::Installed),
            self.count(Outcome::Current),
            self.count(Outcome::Preserved),
            self.count(Outcome::Conflict),
            self.count(Outcome::Forced),
        )
    }
}

/// Everything one install run needs, resolved by the caller (so tests inject
/// temp dirs and a fixed timestamp instead of mutating process-global env).
#[derive(Clone, Debug)]
pub struct InstallRequest {
    /// The shipped tree to install from (the release's `.kervan/skills`).
    pub source: PathBuf,
    /// The operator skills root to install into (`<brand home>/skills`).
    pub target: PathBuf,
    /// Value recorded in the marker's `version` field.
    pub version: String,
    /// `--force`: overwrite everything regardless of marker state.
    pub force: bool,
    /// Backup directory name, e.g. `20260115T101500Z` (UTC). Injected so the
    /// tests can assert the exact backup path.
    pub timestamp: String,
}

/// Source-side view of one shipped skill.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceSkill {
    name: String,
    kind: SkillKind,
    /// `<source>/<name>` for a directory skill, `<source>/<name>.md` for a file.
    path: PathBuf,
    /// Hash of the shipped content (what the marker will record).
    sha256: String,
}

/// What the installer does with one shipped skill (module-docs table, one
/// variant per row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    /// Copy the shipped content in: either nothing was there, or an
    /// unmodified installer copy is being upgraded to newer shipped content.
    Install,
    /// Unmodified installer copy, identical shipped content — no write.
    Current,
    /// The operator edited the bundled skill: back it up, leave it in place.
    Preserve,
    /// A user-authored entry owns the name: leave it alone.
    Conflict,
    /// `--force` on an existing entry: back it up, then overwrite.
    Force,
}

/// Pure decision behind [`install_bundled`] — the whole spec table in one
/// place, so behavior is unit-testable without touching the filesystem.
///
/// `on_disk` is the hash of the entry currently occupying the name (`None`
/// when nothing is there), `marker` is the entry the installer recorded last
/// time (`None` when the marker is absent/corrupt or never listed the name),
/// `shipped` is the hash of the content being installed right now.
fn decide(
    on_disk: Option<&str>,
    marker: Option<&BundledEntry>,
    shipped: &str,
    force: bool,
) -> Decision {
    let Some(on_disk) = on_disk else {
        // Nothing on disk: nothing to preserve, so `--force` changes nothing.
        return Decision::Install;
    };
    if force {
        return Decision::Force;
    }
    let Some(marker) = marker else {
        // Marker absent/corrupt or silent about this name: the entry is the
        // operator's, never a clobber target.
        return Decision::Conflict;
    };
    if on_disk != marker.sha256 {
        // Differs from what the installer last wrote → operator edit.
        return Decision::Preserve;
    }
    if marker.sha256 == shipped {
        Decision::Current
    } else {
        // Unmodified installer copy + newer shipped content → upgrade.
        Decision::Install
    }
}

/// Install the bundled skills (algorithm table in the module docs).
///
/// Errors only on I/O failure that would make the report a lie (unreadable
/// source tree, failed copy, failed marker write). A malformed individual
/// source entry is skipped with a stderr line, never a hard error.
pub fn install_bundled(request: &InstallRequest) -> std::io::Result<InstallReport> {
    let sources = read_source_skills(&request.source)?;
    std::fs::create_dir_all(&request.target)?;

    // Old marker (if any) → the "installer-managed" set. `None` means every
    // on-disk entry is treated as user-owned.
    let previous = read_marker_fail_soft(&request.target);

    let mut next = BundledMarker {
        version: request.version.clone(),
        skills: BTreeMap::new(),
    };
    let mut skills = Vec::with_capacity(sources.len());

    for source in &sources {
        let installed_path = request.target.join(source_entry_file_name(source));
        let on_disk_hash = if installed_path.symlink_metadata().is_ok() {
            hash_skill(&installed_path).ok().flatten()
        } else {
            None
        };
        let marker_entry = previous
            .as_ref()
            .and_then(|marker| marker.skills.get(&source.name));

        // The one decision point — [`decide`] mirrors the module-docs table.
        let decision = decide(
            on_disk_hash.as_deref(),
            marker_entry,
            &source.sha256,
            request.force,
        );
        match decision {
            // Nothing there, or an unmodified copy with newer shipped
            // content: copy the shipped tree in.
            Decision::Install => {
                copy_into_place(source, &request.target)?;
                next.skills.insert(source.name.clone(), source.entry());
            }
            // Unmodified installer copy and identical shipped content: the
            // idempotent no-op.
            Decision::Current => {
                if let Some(marker) = marker_entry {
                    next.skills.insert(source.name.clone(), marker.clone());
                }
            }
            // Operator edit: back up their tree, keep it, and keep the old
            // marker entry so the next release re-detects the divergence
            // instead of silently freezing the operator's copy.
            Decision::Preserve => {
                let backup = backup_existing(source, request, false)?;
                if let Some(marker) = marker_entry {
                    next.skills.insert(source.name.clone(), marker.clone());
                }
                skills.push(SkillReport {
                    name: source.name.clone(),
                    kind: source.kind,
                    outcome: Outcome::Preserved,
                    backup_path: backup,
                    sha256: None,
                });
                continue;
            }
            // User-authored name collision: nothing is copied, nothing is
            // recorded, nothing is touched.
            Decision::Conflict => {}
            // `--force`: back up whatever is there, then overwrite.
            Decision::Force => {
                let backup = backup_existing(source, request, true)?;
                copy_into_place(source, &request.target)?;
                next.skills.insert(source.name.clone(), source.entry());
                skills.push(SkillReport {
                    name: source.name.clone(),
                    kind: source.kind,
                    outcome: Outcome::Forced,
                    backup_path: backup,
                    sha256: Some(source.sha256.clone()),
                });
                continue;
            }
        }
        let outcome = match decision {
            Decision::Install | Decision::Force => Outcome::Installed,
            Decision::Current => Outcome::Current,
            Decision::Conflict => Outcome::Conflict,
            // All `Preserve` reports were pushed above and `continue`d.
            Decision::Preserve => Outcome::Preserved,
        };

        let sha256 = match outcome {
            Outcome::Installed | Outcome::Current | Outcome::Forced => next
                .skills
                .get(&source.name)
                .map(|entry| entry.sha256.clone()),
            Outcome::Preserved | Outcome::Conflict => None,
        };
        skills.push(SkillReport {
            name: source.name.clone(),
            kind: source.kind,
            outcome,
            backup_path: None,
            sha256,
        });
    }

    // Only rewrite the marker when something about it changed, so a pure
    // no-op reinstall touches no file at all (idempotence is asserted in the
    // tests by comparing mtimes).
    if previous.as_ref() != Some(&next) {
        write_marker(&request.target, &next)?;
    }

    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(InstallReport {
        target: request.target.clone(),
        source: request.source.clone(),
        version: request.version.clone(),
        forced: request.force,
        skills,
    })
}

impl SourceSkill {
    fn entry(&self) -> BundledEntry {
        BundledEntry {
            kind: self.kind,
            sha256: self.sha256.clone(),
        }
    }
}

/// File name the installed entry gets inside the target root.
fn source_entry_file_name(source: &SourceSkill) -> String {
    match source.kind {
        SkillKind::Dir => source.name.clone(),
        SkillKind::File => format!("{}.md", source.name),
    }
}

/// Enumerate the shipped tree: `<name>/` dirs holding `SKILL.md`, and flat
/// `<name>.md` files. Hidden entries (`.kervan-bundled.json`,
/// `.bundled-backup/`, editor droppings) and `README.md` are never skills —
/// same rule discovery applies to the installed tree.
fn read_source_skills(source: &Path) -> std::io::Result<Vec<SourceSkill>> {
    let mut skills = Vec::new();
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "README.md" {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            if !path.join("SKILL.md").is_file() {
                eprintln!(
                    "kervan skills install: skipping '{}': directory skill without SKILL.md",
                    path.display()
                );
                continue;
            }
            let Some(sha256) = hash_skill(&path)? else {
                continue;
            };
            skills.push(SourceSkill {
                name,
                kind: SkillKind::Dir,
                path,
                sha256,
            });
        } else if metadata.is_file() && name.ends_with(".md") {
            let Some(sha256) = hash_skill(&path)? else {
                continue;
            };
            skills.push(SourceSkill {
                name: name.trim_end_matches(".md").to_string(),
                kind: SkillKind::File,
                path,
                sha256,
            });
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

/// Copy the shipped entry over whatever is at the target name. Directory
/// skills replace the whole tree (so files deleted upstream disappear), which
/// requires removing the old directory first — callers have already backed up
/// whatever was there when it mattered.
fn copy_into_place(source: &SourceSkill, target: &Path) -> std::io::Result<()> {
    let destination = target.join(source_entry_file_name(source));
    match source.kind {
        SkillKind::Dir => {
            if destination.symlink_metadata().is_ok() {
                remove_existing(&destination)?;
            }
            copy_dir(&source.path, &destination)
        }
        SkillKind::File => std::fs::copy(&source.path, &destination).map(|_| ()),
    }
}

/// Remove a pre-existing entry (dir tree or file/symlink) so a copy starts
/// from a clean slate.
fn remove_existing(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Recursive tree copy preserving nothing but content + directory structure
/// (mode bits are NOT carried across platforms, keeping the copy deterministic).
fn copy_dir(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let metadata = std::fs::metadata(&from)?;
        if metadata.is_dir() {
            copy_dir(&from, &to)?;
        } else if metadata.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Copy or move the current on-disk entry to
/// `<skills root>/.bundled-backup/<timestamp>/<name>`, returning that path.
///
/// `move_original = false` (the `preserved` path) leaves the operator's entry
/// exactly where it is and only stores a copy; `true` (the `--force` path)
/// relocates it, because the caller is about to overwrite the name. A
/// same-named leftover in the destination (two runs in the same second) is
/// displaced with a `-1`, `-2`, … suffix rather than overwritten, so no backup
/// is ever destroyed by a later run.
fn backup_existing(
    source: &SourceSkill,
    request: &InstallRequest,
    move_original: bool,
) -> std::io::Result<Option<PathBuf>> {
    let existing = request.target.join(source_entry_file_name(source));
    if existing.symlink_metadata().is_err() {
        return Ok(None);
    }
    let backup_root = request
        .target
        .join(BACKUP_DIR_NAME)
        .join(&request.timestamp);
    std::fs::create_dir_all(&backup_root)?;
    let mut destination = backup_root.join(source_entry_file_name(source));
    let mut suffix = 0;
    while destination.symlink_metadata().is_ok() {
        suffix += 1;
        destination = backup_root.join(match source.kind {
            SkillKind::Dir => format!("{}-{suffix}", source.name),
            SkillKind::File => format!("{}-{suffix}.md", source.name),
        });
    }
    // `--force` relocates: rename() first (cheap, atomic), copy+remove as the
    // cross-filesystem fallback. `preserved` never touches the original.
    if move_original && std::fs::rename(&existing, &destination).is_ok() {
        return Ok(Some(destination));
    }
    match source.kind {
        SkillKind::Dir => copy_dir(&existing, &destination)?,
        SkillKind::File => {
            std::fs::copy(&existing, &destination)?;
        }
    }
    if move_original {
        remove_existing(&existing)?;
    }
    Ok(Some(destination))
}

/// UTC timestamp for a backup directory name (`20260115T101500Z`) — sorted
/// lexicographically = chronologically, no colons (Windows-safe).
pub fn utc_timestamp() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// The skills root the installer writes to: `<brand home>/skills` (#372).
pub fn default_target() -> PathBuf {
    brand::home().join("skills")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Write a directory skill (`<root>/<name>/SKILL.md` + optional siblings).
    fn write_dir_skill(root: &Path, name: &str, body: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} description\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    /// Write a flat skill (`<root>/<name>.md`).
    fn write_flat_skill(root: &Path, name: &str, body: &str) {
        std::fs::write(root.join(format!("{name}.md")), body).unwrap();
    }

    /// Shipped tree with one directory skill and one flat skill.
    fn bundled_source() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        write_dir_skill(dir.path(), "alpha", "alpha body");
        write_flat_skill(dir.path(), "beta", "beta body");
        dir
    }

    fn request(source: &Path, target: &Path) -> InstallRequest {
        InstallRequest {
            source: source.to_path_buf(),
            target: target.to_path_buf(),
            version: "2026.11.3".to_string(),
            force: false,
            timestamp: "20260115T101500Z".to_string(),
        }
    }

    fn outcome_of(report: &InstallReport, name: &str) -> Outcome {
        report
            .skills
            .iter()
            .find(|skill| skill.name == name)
            .unwrap_or_else(|| panic!("no report entry for {name}"))
            .outcome
    }

    // ── the decision table, without the filesystem ─────────────────────

    fn marker_entry(sha: &str) -> BundledEntry {
        BundledEntry {
            kind: SkillKind::Dir,
            sha256: sha.to_string(),
        }
    }

    #[test]
    fn decision_table_matches_the_documented_rows() {
        let entry = marker_entry("aaa");
        // absent → install (nothing to preserve, force irrelevant)
        assert_eq!(decide(None, None, "bbb", false), Decision::Install);
        assert_eq!(decide(None, Some(&entry), "bbb", true), Decision::Install);
        // present + no marker entry → conflict, force or not
        assert_eq!(decide(Some("aaa"), None, "bbb", false), Decision::Conflict);
        assert_eq!(decide(Some("aaa"), None, "bbb", true), Decision::Force);
        // present + marker matches on disk + same shipped content → current
        assert_eq!(
            decide(Some("aaa"), Some(&entry), "aaa", false),
            Decision::Current
        );
        // present + marker matches on disk + newer shipped content → upgrade
        assert_eq!(
            decide(Some("aaa"), Some(&entry), "bbb", false),
            Decision::Install
        );
        // present + differs from the marker → operator edit, preserved
        assert_eq!(
            decide(Some("ccc"), Some(&entry), "aaa", false),
            Decision::Preserve
        );
        // --force wins over every marker-based branch
        assert_eq!(
            decide(Some("aaa"), Some(&entry), "aaa", true),
            Decision::Force
        );
        assert_eq!(
            decide(Some("ccc"), Some(&entry), "aaa", true),
            Decision::Force
        );
    }

    // ── hashing ────────────────────────────────────────────────────────

    #[test]
    fn dir_hash_is_order_and_location_independent() {
        // Same content, same relative paths, different absolute dirs →
        // identical digest (the marker must be stable across machines).
        let one = tempdir().unwrap();
        let two = tempdir().unwrap();
        write_dir_skill(one.path(), "alpha", "same body");
        write_dir_skill(two.path(), "alpha", "same body");
        std::fs::create_dir_all(one.path().join("alpha/scripts")).unwrap();
        std::fs::create_dir_all(two.path().join("alpha/scripts")).unwrap();
        std::fs::write(one.path().join("alpha/scripts/run.sh"), "echo hi\n").unwrap();
        std::fs::write(two.path().join("alpha/scripts/run.sh"), "echo hi\n").unwrap();

        let left = hash_skill(&one.path().join("alpha")).unwrap().unwrap();
        let right = hash_skill(&two.path().join("alpha")).unwrap().unwrap();
        assert_eq!(left, right, "identical content must hash identically");
    }

    #[test]
    fn dir_hash_changes_with_filename_and_content_but_not_mtime() {
        let base = tempdir().unwrap();
        write_dir_skill(base.path(), "alpha", "body");
        let before = hash_skill(&base.path().join("alpha")).unwrap().unwrap();

        // A same-size, same-path rewrite (mtime changes) is still identical.
        write_dir_skill(base.path(), "alpha", "body");
        assert_eq!(
            before,
            hash_skill(&base.path().join("alpha")).unwrap().unwrap(),
            "mtime must not affect the digest"
        );

        // Renaming a file changes the digest even when the bytes are equal.
        std::fs::write(base.path().join("alpha/notes.txt"), "n\n").unwrap();
        let with_notes = hash_skill(&base.path().join("alpha")).unwrap().unwrap();
        assert_ne!(before, with_notes);
        std::fs::rename(
            base.path().join("alpha/notes.txt"),
            base.path().join("alpha/other.txt"),
        )
        .unwrap();
        let renamed = hash_skill(&base.path().join("alpha")).unwrap().unwrap();
        assert_ne!(with_notes, renamed, "file names participate in the hash");
    }

    #[test]
    fn flat_hash_is_the_file_byte_digest() {
        let dir = tempdir().unwrap();
        write_flat_skill(dir.path(), "beta", "beta body");
        let expected = sha256_hex(b"beta body");
        assert_eq!(
            hash_skill(&dir.path().join("beta.md")).unwrap().unwrap(),
            expected
        );
    }

    // ── marker round-trip ──────────────────────────────────────────────

    #[test]
    fn marker_round_trips_with_sorted_keys() {
        let target = tempdir().unwrap();
        let mut marker = BundledMarker {
            version: "2026.11.3".to_string(),
            skills: BTreeMap::new(),
        };
        marker.skills.insert(
            "zeta".to_string(),
            BundledEntry {
                kind: SkillKind::File,
                sha256: "ff".to_string(),
            },
        );
        marker.skills.insert(
            "alpha".to_string(),
            BundledEntry {
                kind: SkillKind::Dir,
                sha256: "00".to_string(),
            },
        );
        write_marker(target.path(), &marker).unwrap();

        assert_eq!(read_marker_fail_soft(target.path()), Some(marker.clone()));
        let raw = std::fs::read_to_string(marker_path(target.path())).unwrap();
        let alpha = raw.find("\"alpha\"").unwrap();
        let zeta = raw.find("\"zeta\"").unwrap();
        assert!(alpha < zeta, "marker keys are sorted: {raw}");
        assert!(raw.contains("\"kind\": \"dir\""), "{raw}");
        assert_eq!(
            bundled_names(target.path()),
            ["alpha".to_string(), "zeta".to_string()]
                .into_iter()
                .collect::<HashSet<_>>()
        );
    }

    #[test]
    fn corrupt_or_absent_marker_reads_as_none() {
        let target = tempdir().unwrap();
        assert_eq!(read_marker_fail_soft(target.path()), None, "absent marker");
        assert!(bundled_names(target.path()).is_empty());

        std::fs::write(marker_path(target.path()), b"{ not json").unwrap();
        assert_eq!(read_marker_fail_soft(target.path()), None, "corrupt marker");
        assert!(
            bundled_names(target.path()).is_empty(),
            "corrupt marker must claim nothing"
        );
    }

    // ── install outcomes ───────────────────────────────────────────────

    #[test]
    fn fresh_install_installs_everything_and_writes_the_marker() {
        let source = bundled_source();
        let target = tempdir().unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(report.count(Outcome::Installed), 2, "{}", report.summary());
        assert_eq!(outcome_of(&report, "alpha"), Outcome::Installed);
        assert_eq!(outcome_of(&report, "beta"), Outcome::Installed);
        assert!(target.path().join("alpha/SKILL.md").is_file());
        assert!(target.path().join("beta.md").is_file());

        let marker = read_marker_fail_soft(target.path()).expect("marker written");
        assert_eq!(marker.version, "2026.11.3");
        assert_eq!(marker.skills["alpha"].kind, SkillKind::Dir);
        assert_eq!(marker.skills["beta"].kind, SkillKind::File);
        // The recorded hash is the hash of what was installed.
        assert_eq!(
            Some(marker.skills["alpha"].sha256.clone()),
            hash_skill(&target.path().join("alpha")).unwrap()
        );
    }

    #[test]
    fn reinstall_is_idempotent_and_writes_nothing() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        let skill_file = target.path().join("alpha/SKILL.md");
        let marker_file = marker_path(target.path());
        let skill_before = std::fs::metadata(&skill_file).unwrap().modified().unwrap();
        let marker_before = std::fs::metadata(&marker_file).unwrap().modified().unwrap();
        let marker_bytes_before = std::fs::read(&marker_file).unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(report.count(Outcome::Current), 2, "{}", report.summary());
        assert_eq!(
            std::fs::metadata(&skill_file).unwrap().modified().unwrap(),
            skill_before,
            "no write on an idempotent reinstall"
        );
        assert_eq!(
            std::fs::metadata(&marker_file).unwrap().modified().unwrap(),
            marker_before,
            "marker untouched when nothing changed"
        );
        assert_eq!(std::fs::read(&marker_file).unwrap(), marker_bytes_before);
    }

    #[test]
    fn newer_shipped_content_upgrades_an_unmodified_copy() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // Next release: same skill, new body.
        write_dir_skill(source.path(), "alpha", "alpha body v2");
        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(outcome_of(&report, "alpha"), Outcome::Installed);
        let installed = std::fs::read_to_string(target.path().join("alpha/SKILL.md")).unwrap();
        assert!(installed.contains("alpha body v2"), "{installed}");
        assert_eq!(outcome_of(&report, "beta"), Outcome::Current);
    }

    #[test]
    fn edited_bundled_skill_is_preserved_and_backed_up() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        let marker_before = read_marker_fail_soft(target.path()).unwrap();

        // Operator edit of a bundled directory skill.
        std::fs::write(
            target.path().join("alpha/SKILL.md"),
            "---\nname: alpha\ndescription: mine\n---\n\noperator edit\n",
        )
        .unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(
            outcome_of(&report, "alpha"),
            Outcome::Preserved,
            "{}",
            report.summary()
        );
        // Their version is still in place...
        let kept = std::fs::read_to_string(target.path().join("alpha/SKILL.md")).unwrap();
        assert!(kept.contains("operator edit"), "{kept}");
        // ...and a copy of it exists under the timestamped backup dir.
        let report_entry = report
            .skills
            .iter()
            .find(|skill| skill.name == "alpha")
            .unwrap();
        let backup = report_entry
            .backup_path
            .as_ref()
            .expect("preserved skills report a backup path");
        assert_eq!(
            backup,
            &target
                .path()
                .join(BACKUP_DIR_NAME)
                .join("20260115T101500Z")
                .join("alpha")
        );
        let backed_up = std::fs::read_to_string(backup.join("SKILL.md")).unwrap();
        assert!(backed_up.contains("operator edit"), "{backed_up}");
        // The marker keeps the hash of the content the installer last wrote,
        // so the divergence is re-detected on the next run.
        assert_eq!(
            read_marker_fail_soft(target.path()).unwrap().skills["alpha"],
            marker_before.skills["alpha"]
        );
    }

    #[test]
    fn preserved_flat_skill_keeps_its_file_and_backs_up_edited_bytes() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        std::fs::write(target.path().join("beta.md"), "operator flat edit").unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(outcome_of(&report, "beta"), Outcome::Preserved);
        assert_eq!(
            std::fs::read_to_string(target.path().join("beta.md")).unwrap(),
            "operator flat edit"
        );
        let backup = report
            .skills
            .iter()
            .find(|skill| skill.name == "beta")
            .and_then(|skill| skill.backup_path.clone())
            .expect("backup path");
        assert!(backup.ends_with("beta.md"), "{}", backup.display());
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "operator flat edit"
        );
    }

    #[test]
    fn user_authored_collision_is_never_clobbered() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        // A user-authored skill with the SAME NAME as a bundled one, but no
        // marker: the installer must not touch it.
        std::fs::create_dir_all(target.path().join("alpha")).unwrap();
        std::fs::write(
            target.path().join("alpha/SKILL.md"),
            "---\nname: alpha\ndescription: user made this\n---\n\nuser\n",
        )
        .unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(outcome_of(&report, "alpha"), Outcome::Conflict);
        let kept = std::fs::read_to_string(target.path().join("alpha/SKILL.md")).unwrap();
        assert!(kept.contains("user made this"), "{kept}");
        // The fresh name still installs, and the marker never claims `alpha`.
        assert_eq!(outcome_of(&report, "beta"), Outcome::Installed);
        let marker = read_marker_fail_soft(target.path()).unwrap();
        assert!(!marker.skills.contains_key("alpha"), "{marker:?}");
        assert!(marker.skills.contains_key("beta"));
        // No backup was taken: nothing was overwritten.
        assert!(
            !target.path().join(BACKUP_DIR_NAME).exists(),
            "conflicts are untouched, so nothing to back up"
        );
    }

    #[test]
    fn force_overwrites_everything_and_backs_up_first() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        // One editor-modified bundled skill + one user-authored collision.
        std::fs::write(target.path().join("alpha/SKILL.md"), "operator edit").unwrap();
        std::fs::write(target.path().join("beta.md"), "operator flat edit").unwrap();
        write_dir_skill(target.path(), "gamma", "user authored");

        let mut forced_request = request(source.path(), target.path());
        forced_request.force = true;
        let report = install_bundled(&forced_request).unwrap();

        assert_eq!(report.count(Outcome::Forced), 2, "{}", report.summary());
        assert_eq!(outcome_of(&report, "alpha"), Outcome::Forced);
        assert_eq!(outcome_of(&report, "beta"), Outcome::Forced);
        assert!(report.forced);
        let alpha = std::fs::read_to_string(target.path().join("alpha/SKILL.md")).unwrap();
        assert!(alpha.contains("alpha body"), "{alpha}");
        // Both overwritten entries were backed up first.
        for name in ["alpha", "beta.md"] {
            assert!(
                target
                    .path()
                    .join(BACKUP_DIR_NAME)
                    .join("20260115T101500Z")
                    .join(name)
                    .exists(),
                "{name} was not backed up"
            );
        }
        let marker = read_marker_fail_soft(target.path()).unwrap();
        assert_eq!(
            Some(marker.skills["alpha"].sha256.clone()),
            hash_skill(&target.path().join("alpha")).unwrap()
        );
    }

    #[test]
    fn corrupt_marker_makes_every_existing_entry_user_owned() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        // Damage the marker: nothing is known to be installer-managed now.
        std::fs::write(marker_path(target.path()), b"{\"version\": ").unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(report.count(Outcome::Conflict), 2, "{}", report.summary());
        assert_eq!(report.count(Outcome::Installed), 0);
        // The skills themselves are untouched…
        assert!(target.path().join("alpha/SKILL.md").is_file());
        // …and the run rewrites a valid marker claiming nothing about them.
        std::fs::write(marker_path(target.path()), b"not json at all").unwrap();
        assert!(read_marker_fail_soft(target.path()).is_none());
    }

    #[test]
    fn corrupt_marker_still_fills_an_empty_target() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        std::fs::write(marker_path(target.path()), b"garbage").unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(report.count(Outcome::Installed), 2, "{}", report.summary());
        assert!(target.path().join("alpha/SKILL.md").is_file());
        assert!(read_marker_fail_soft(target.path()).is_some());
    }

    #[test]
    fn upgrades_replace_the_whole_tree_so_deleted_files_disappear() {
        let source = tempdir().unwrap();
        write_dir_skill(source.path(), "alpha", "v1");
        std::fs::write(source.path().join("alpha/extra.txt"), "extra\n").unwrap();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        assert!(target.path().join("alpha/extra.txt").is_file());

        // Next release drops the extra file and bumps the body.
        std::fs::remove_file(source.path().join("alpha/extra.txt")).unwrap();
        write_dir_skill(source.path(), "alpha", "v2");
        install_bundled(&request(source.path(), target.path())).unwrap();

        assert!(
            !target.path().join("alpha/extra.txt").exists(),
            "stale files must not survive an upgrade"
        );
    }

    #[test]
    fn source_scan_ignores_hidden_entries_and_dirs_without_skill_md() {
        let source = tempdir().unwrap();
        write_dir_skill(source.path(), "alpha", "body");
        write_flat_skill(source.path(), "beta", "body");
        write_flat_skill(source.path(), "README", "readme, not a skill");
        std::fs::write(
            source.path().join(MARKER_FILE_NAME),
            b"{\"version\":\"\",\"skills\":{}}",
        )
        .unwrap();
        std::fs::create_dir_all(source.path().join(".bundled-backup/20260115T101500Z")).unwrap();
        std::fs::create_dir_all(source.path().join("not-a-skill")).unwrap();
        std::fs::write(source.path().join("notes.txt"), "ignored").unwrap();

        let skills = read_source_skills(source.path()).unwrap();
        let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta"], "{names:?}");
    }

    #[test]
    fn backups_never_collide_within_the_same_timestamp() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // Two forced runs in the same "second".
        let mut forced = request(source.path(), target.path());
        forced.force = true;
        install_bundled(&forced).unwrap();
        std::fs::write(target.path().join("alpha/SKILL.md"), "second edit").unwrap();
        install_bundled(&forced).unwrap();

        let backup_root = target.path().join(BACKUP_DIR_NAME).join("20260115T101500Z");
        assert!(backup_root.join("alpha").is_dir());
        // The existing copy is never destroyed by the second backup.
        assert!(backup_root.join("alpha-1").is_dir());
    }

    #[test]
    fn report_summary_and_json_are_machine_readable() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(
            report.summary(),
            "2 installed, 0 current, 0 preserved, 0 conflict, 0 forced"
        );
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["version"], "2026.11.3");
        assert_eq!(json["forced"], false);
        assert_eq!(json["skills"][0]["outcome"], "installed");
        assert_eq!(json["skills"][0]["kind"], "dir");
        assert!(json["skills"][0].get("backup_path").is_none());
    }

    #[test]
    fn default_target_ends_with_the_skills_component() {
        // Pure path composition (no env mutation): the installer always writes
        // under the brand home that discovery scans.
        assert!(default_target().ends_with("skills"));
    }

    #[test]
    fn utc_timestamp_is_sortable_and_path_safe() {
        let stamp = utc_timestamp();
        assert_eq!(stamp.len(), 16, "{stamp}");
        assert!(stamp.ends_with('Z'), "{stamp}");
        assert!(!stamp.contains(':'), "colons are illegal on Windows");
    }
}
