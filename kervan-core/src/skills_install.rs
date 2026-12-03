//! Bundled-skill installer + provenance marker (#372, PR 1 of 2).
//!
//! The shipped first-party skills live in the release tree's `.kervan/skills/`
//! and get copied into the operator's skills root (`<state root>/skills`,
//! [`brand::state_dir`]) at install time. `install.sh` used to do that with a bare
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
//! | on disk | marker | on-disk vs marker | on-disk vs shipped | action | report |
//! |---|---|---|---|---|---|
//! | absent | any | — | — | copy in | [`Outcome::Installed`] |
//! | present | absent (name not in marker) | — | — | **leave alone** (user-authored name collision, even if the bytes happen to match) | [`Outcome::Conflict`] |
//! | present | present | equal | equal | nothing (idempotent reinstall) | [`Outcome::Current`] |
//! | present | present | equal | differs | upgrade in place (unmodified installer copy, new release) | [`Outcome::Installed`] |
//! | present | present | differs | equal | **adopt**: an interrupted run already swapped the shipped content in but never rewrote the marker — record the shipped digest, write nothing | [`Outcome::Current`] |
//! | present | present | differs | differs | **editor's copy stays**; their tree is backed up, old marker entry kept | [`Outcome::Preserved`] |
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
//! ## Interruption and concurrency safety (#377)
//!
//! `decide()` classifies by content hash alone, so it cannot tell "the
//! installer's own partial write" from "the operator edited this". The writer
//! therefore never exposes a partial tree in the first place:
//!
//! * **Stage + rename.** A skill is copied into a sibling
//!   `<name>.kervan-stage-<pid>` (dir skill) or
//!   `<name>.md.kervan-stage-<pid>` (flat skill) and only then renamed onto the
//!   destination name. For a directory skill that already exists, the live tree
//!   is first renamed to `<name>.old-<pid>`, the staged tree is renamed into
//!   place, and the `.old` tree is deleted best-effort — so the visible entry is
//!   always the old content, absent for an instant, or the new content, and
//!   never a mix of the two. (`RENAME_EXCHANGE` is not used, hence that
//!   sub-millisecond window in which the name does not exist; the content is
//!   installer-owned and the next run restores or re-installs, so it is benign.)
//!   A flat skill is renamed straight over the existing file (atomic on POSIX
//!   and on NTFS): no old copy, no window.
//! * **Marker self-heal.** The marker is written once, AFTER the swaps, so a
//!   crash in between leaves the shipped content on disk with the previous
//!   digest recorded. The next run must not read that as an operator edit: when
//!   the marker *has* an entry for the name and the on-disk content equals the
//!   shipped content, [`Decision::Adopt`] records the shipped digest and copies
//!   nothing (#379). An entry the marker does NOT know stays a
//!   [`Outcome::Conflict`] even if its bytes match — a user-authored skill is
//!   never silently adopted. There is no similar skew for a partially copied
//!   tree, because the stage entry means no partial tree is ever visible.
//! * **Residue sweep.** Remnants of a crashed run (`*.kervan-stage-<pid>` /
//!   `*.old-<pid>` other than our own pid) are removed at the start of the next
//!   run, so garbage never accumulates and never becomes a visible skill. The
//!   sweep only claims remnants it can prove are its own (#390): the entry name
//!   it shadows must be a source skill of this run or a name the marker already
//!   records. An operator skill that merely *looks* like a leftover
//!   (`foo.old-1234`, `bar.md.kervan-stage-1234`) is left untouched, and every
//!   removal is logged to stderr instead of being silent.
//! * **Lock.** `<skills root>/.kervan-bundled.lock` is held for the whole of
//!   [`install_bundled`], so two concurrent installers serialize instead of
//!   interleaving their copies. Contention waits up to [`LOCK_WAIT`] and then
//!   fails with the lock path in the message — never an unbounded spin.
//!   `flock(2)` is used on unix (the kernel drops it when the process dies, so
//!   it cannot go stale); on non-unix targets the primitive is a documented
//!   no-op and the stage+rename step alone carries the guarantee.
//!
//! ## Empty source refusal (#377)
//!
//! A source tree that yields **zero** skills is a hard error and writes nothing
//! — no marker, no skills. Anything else would silently demote every installed
//! builtin (an empty marker set makes every on-disk entry a later `conflict`,
//! i.e. permanently user-owned, never upgraded again).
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

/// Advisory lock file, relative to the skills root, held for the whole of
/// [`install_bundled`] so two concurrent runs serialize instead of
/// interleaving their copies (#377).
pub const LOCK_FILE_NAME: &str = ".kervan-bundled.lock";

/// How long a run waits for a concurrent installer before failing.
pub const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Poll interval for the unix `flock(2)` poll loop in [`lock_exclusive`] — the
/// non-unix lock is a documented no-op, so this is unix-only (a Windows build
/// would otherwise carry a dead constant, #379).
#[cfg(unix)]
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// Infix of the sibling entry a skill is copied into before it is renamed onto
/// its real name: `<name>.kervan-stage-<pid>` (dir) / `<name>.md.kervan-stage-<pid>`
/// (flat). Also the prefix of the residue sweep (#377).
const STAGE_INFIX: &str = ".kervan-stage-";

/// Infix of the transient name a live directory skill is renamed to while the
/// staged tree is renamed into place: `<name>.old-<pid>` (#377).
const OLD_INFIX: &str = ".old-";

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
// Install lock (#377)
// ══════════════════════════════════════════════════════════════════════

/// `<skills root>/.kervan-bundled.lock`.
pub fn lock_path(skills_root: &Path) -> PathBuf {
    skills_root.join(LOCK_FILE_NAME)
}

/// Exclusive lock over one skills root, released when the guard is dropped
/// (and, on unix, by the kernel if the process dies — it cannot go stale).
#[derive(Debug)]
struct SkillsLock {
    /// The lock is the open file description; holding it IS the lock.
    _file: std::fs::File,
}

impl SkillsLock {
    /// Take the lock, waiting up to [`LOCK_WAIT`] for a concurrent run.
    fn acquire(skills_root: &Path) -> std::io::Result<Self> {
        Self::acquire_within(skills_root, LOCK_WAIT)
    }

    fn acquire_within(skills_root: &Path, wait: std::time::Duration) -> std::io::Result<Self> {
        let path = lock_path(skills_root);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        lock_exclusive(&file, &path, wait)?;
        Ok(Self { _file: file })
    }
}

/// Bounded-wait exclusive lock on an already-open file.
///
/// `flock(2)` on unix: `LOCK_EX | LOCK_NB` in a poll loop, so a second
/// installer waits (up to `wait`) instead of interleaving, and a crashed holder
/// releases automatically. `EWOULDBLOCK`/`EINTR` mean "someone else has it,
/// keep waiting"; anything else is a real I/O error and is surfaced.
#[cfg(unix)]
fn lock_exclusive(
    file: &std::fs::File,
    path: &Path,
    wait: std::time::Duration,
) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;

    let deadline = std::time::Instant::now() + wait;
    loop {
        // SAFETY: `file` owns a valid descriptor for the duration of the call
        // and `flock` only needs the fd, not any Rust-side invariant.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        let contended = matches!(
            error.raw_os_error(),
            Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN || code == libc::EINTR
        );
        if !contended {
            return Err(std::io::Error::new(
                error.kind(),
                format!("could not lock '{}': {error}", path.display()),
            ));
        }
        if std::time::Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!(
                    "another bundled-skill install is running: '{}' stayed locked for {}s \
                     (wait for it to finish, or remove the lock file if its process is gone)",
                    path.display(),
                    wait.as_secs()
                ),
            ));
        }
        std::thread::sleep(LOCK_POLL);
    }
}

/// Non-unix: no dependency-free advisory lock primitive is in this crate, so
/// the lock is a no-op and *stage + rename is the whole guarantee* (#377): a
/// concurrent run can still interleave whole-skill swaps, but each swap is
/// atomic and one version always wins outright — never a mixed tree, never a
/// truncated one.
#[cfg(not(unix))]
fn lock_exclusive(
    _file: &std::fs::File,
    _path: &Path,
    _wait: std::time::Duration,
) -> std::io::Result<()> {
    Ok(())
}

/// Names this run may legitimately claim as its own: every source skill being
/// installed plus every name the previous marker recorded. The marker half
/// matters because a skill that dropped out of this release still leaves
/// remnants behind — its name is installer-managed even though nothing is being
/// installed under it anymore.
fn managed_names(sources: &[SourceSkill], previous: Option<&BundledMarker>) -> HashSet<String> {
    let mut names: HashSet<String> = sources.iter().map(|source| source.name.clone()).collect();
    if let Some(marker) = previous {
        names.extend(marker.skills.keys().cloned());
    }
    names
}

/// Remove `*.kervan-stage-<pid>` / `*.old-<pid>` remnants left by a crashed
/// run (#377). Runs under the install lock, so any remnant that is not our own
/// pid belongs to a run that is no longer alive. Best effort: a remnant we
/// cannot delete is reported, never fatal — it is not part of the install.
///
/// **Ownership check (#390).** A remnant is only swept when [`is_owned_residue`]
/// says the name it shadows is one this run manages (`managed` = source names ∪
/// marker names). Without that check an operator skill literally called
/// `foo.old-1234`, or a flat `bar.md.kervan-stage-1234`, would be deleted by a
/// sweep that cannot tell it from a crash leftover.
///
/// Every removal is logged to stderr and returned, so the log and the return
/// value can never disagree; tests assert on the returned list because stderr is
/// not capturable in-process.
fn sweep_residue(skills_root: &Path, managed: &HashSet<String>) -> std::io::Result<Vec<PathBuf>> {
    let own_pid = std::process::id();
    let mut swept: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(skills_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_owned_residue(&name, managed) {
            continue;
        }
        match residue_owner(&name) {
            Some(pid) if pid != own_pid => {
                let path = entry.path();
                match remove_existing(&path) {
                    Ok(()) => {
                        eprintln!("kervan skills install: swept leftover '{}'", path.display());
                        swept.push(path);
                    }
                    Err(error) => eprintln!(
                        "kervan skills install: could not remove leftover '{}': {error}",
                        path.display()
                    ),
                }
            }
            _ => {}
        }
    }
    Ok(swept)
}

/// `Some(pid)` when `name` is a staging / displaced remnant of this installer.
fn residue_owner(name: &str) -> Option<u32> {
    residue_parts(name).map(|(_, pid)| pid)
}

/// `Some((stem, pid))` when `name` is a staging / displaced remnant of this
/// installer — the stem being the entry name it shadows.
fn residue_parts(name: &str) -> Option<(&str, u32)> {
    [STAGE_INFIX, OLD_INFIX].iter().find_map(|infix| {
        name.rsplit_once(infix)
            .and_then(|(stem, suffix)| suffix.parse::<u32>().ok().map(|pid| (stem, pid)))
    })
}

/// True when `name` is a remnant this installer is allowed to delete: it looks
/// like one of our temporaries AND the name it shadows is managed this run.
///
/// The stem carries the `.md` suffix for a flat skill's stage entry
/// (`<name>.md.kervan-stage-<pid>`), so both spellings are accepted — a
/// directory-skill remnant matches the bare name, a flat-skill one matches it
/// with or without the suffix.
fn is_owned_residue(name: &str, managed: &HashSet<String>) -> bool {
    let Some((stem, _pid)) = residue_parts(name) else {
        return false;
    };
    if managed.contains(stem) {
        return true;
    }
    stem.strip_suffix(".md")
        .is_some_and(|bare| managed.contains(bare))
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
    /// write happened. Also the report for an adopted tree (the shipped
    /// content was already on disk but the marker had lagged behind, #379).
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
    /// The on-disk content already equals the shipped content but the marker
    /// still holds an older digest (an interrupted run left the swap done and
    /// the marker unwritten, #379): record the shipped digest, write nothing.
    Adopt,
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
        // An interruption can leave the shipped content on disk while the
        // marker still holds the previous digest; adopt it instead of calling
        // it an edit. Only reachable for a name the marker DOES know about —
        // an unmarked (user-authored) entry never gets here, so a user skill
        // that happens to match the shipped bytes stays a `conflict` (#379).
        return if on_disk == shipped {
            Decision::Adopt
        } else {
            Decision::Preserve
        };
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
/// Errors on I/O failure that would make the report a lie (unreadable source
/// tree, failed copy, failed marker write) and on a source tree that yields no
/// skills at all — that one would demote every installed builtin, so it writes
/// nothing (#377). A malformed individual source entry is skipped with a stderr
/// line, never a hard error.
///
/// Safe to call from two threads / two processes on the same target: the whole
/// run happens under [`SkillsLock`], so runs serialize (#377).
pub fn install_bundled(request: &InstallRequest) -> std::io::Result<InstallReport> {
    let sources = read_source_skills(&request.source)?;
    // Nothing to install is a hard error, checked BEFORE anything is created or
    // written: an empty marker rewrite would silently turn every installed
    // builtin into a later `conflict` (permanently user-owned, never upgraded
    // again). This is the packaging-bug / wrong `--source` seat belt.
    if sources.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "source tree '{}' contains no skills — refusing to install (this would demote \
                 installed skills)",
                request.source.display()
            ),
        ));
    }
    std::fs::create_dir_all(&request.target)?;

    // One installer at a time per skills root (#377) — the lock is taken FIRST so
    // the marker read below can never observe a concurrent run's half-finished
    // state.
    let _lock = SkillsLock::acquire(&request.target)?;

    // Old marker (if any) → the "installer-managed" set. `None` means every
    // on-disk entry is treated as user-owned. Read before the sweep because the
    // marker is half of the sweep's ownership check (#390).
    let previous = read_marker_fail_soft(&request.target);

    // Any remnant a crashed run left behind goes before we add ours — but only
    // the ones whose stem this run provably owns (#390). The sweep logs each
    // removal; the returned list is what the tests assert on.
    let _swept = sweep_residue(&request.target, &managed_names(&sources, previous.as_ref()))?;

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
            // The shipped content is already on disk but the marker lagged
            // behind a crash between the swap and `write_marker` (#379): touch
            // nothing, just record the shipped digest so the skew heals and
            // the next release upgrades normally.
            Decision::Adopt => {
                next.skills.insert(source.name.clone(), source.entry());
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
            // `Adopt` writes nothing, so it reports exactly like `Current`.
            Decision::Current | Decision::Adopt => Outcome::Current,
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

/// Copy the shipped entry over whatever is at the target name, without ever
/// exposing a partial tree (#377).
///
/// The content is materialized in a sibling stage entry first; only then does it
/// replace the destination:
///
/// * **dir skill, nothing there** — rename the stage onto the name. One atomic
///   step.
/// * **dir skill, entry present** — rename the live tree to `<name>.old-<pid>`,
///   rename the stage onto the name, then delete the `.old` tree (best effort:
///   a leftover is swept by the next run). If the second rename fails the old
///   tree is put back, so the name is never left empty.
/// * **flat skill** — `rename` the staged file over the existing one, which is
///   atomic on POSIX and on NTFS (Rust maps it to `MoveFileEx(..,
///   MOVEFILE_REPLACE_EXISTING)`). No old copy, no window.
///
/// Directory skills replace the whole tree (so files deleted upstream
/// disappear) — callers have already backed up whatever mattered.
fn copy_into_place(source: &SourceSkill, target: &Path) -> std::io::Result<()> {
    let pid = std::process::id();
    let destination = target.join(source_entry_file_name(source));
    match source.kind {
        SkillKind::Dir => {
            let stage = target.join(format!("{}{}{pid}", source.name, STAGE_INFIX));
            if stage.symlink_metadata().is_ok() {
                remove_existing(&stage)?;
            }
            copy_dir(&source.path, &stage)?;
            if destination.symlink_metadata().is_err() {
                return std::fs::rename(&stage, &destination);
            }
            let displaced = target.join(format!("{}{}{pid}", source.name, OLD_INFIX));
            if displaced.symlink_metadata().is_ok() {
                remove_existing(&displaced)?;
            }
            std::fs::rename(&destination, &displaced)?;
            match std::fs::rename(&stage, &destination) {
                Ok(()) => {
                    if let Err(error) = remove_existing(&displaced) {
                        // Not fatal: the new tree is live, the remnant is only
                        // garbage and the next run sweeps it.
                        eprintln!(
                            "kervan skills install: could not remove replaced tree '{}': {error}",
                            displaced.display()
                        );
                    }
                    Ok(())
                }
                Err(error) => {
                    // Put the operator's tree back: the name must never be
                    // left empty.
                    let _ = std::fs::rename(&displaced, &destination);
                    Err(error)
                }
            }
        }
        SkillKind::File => {
            let stage = target.join(format!("{}.md{}{pid}", source.name, STAGE_INFIX));
            if stage.symlink_metadata().is_ok() {
                remove_existing(&stage)?;
            }
            std::fs::copy(&source.path, &stage)?;
            std::fs::rename(&stage, &destination)
        }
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
/// Recursion and total-byte bounds for the bundle copy (#460 finding 2):
/// a symlink to an ancestor used to recurse until the stack or disk was
/// exhausted, and a symlink pointing outside the tree copied that file
/// into the skills root.
const COPY_MAX_DEPTH: usize = 32;
const COPY_MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

fn copy_dir(source: &Path, destination: &Path) -> std::io::Result<()> {
    copy_dir_bounded(source, destination, 0, &std::cell::Cell::new(0))
}

fn copy_dir_bounded(
    source: &Path,
    destination: &Path,
    depth: usize,
    copied: &std::cell::Cell<u64>,
) -> std::io::Result<()> {
    if depth > COPY_MAX_DEPTH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "skill bundle exceeds the 32-level directory depth limit (symlink cycle? #460)",
        ));
    }
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        // SYMLINK METADATA (#460 finding 2): never follow — a link to an
        // ancestor would recurse forever, a link outside the tree would
        // copy foreign bytes in. Symlinks are skipped with a diagnostic;
        // every other site in this module already used symlink metadata.
        let metadata = match std::fs::symlink_metadata(&from) {
            Ok(m) => m,
            Err(e) => {
                eprintln!(
                    "kervan skills: skipping unreadable entry {}: {}",
                    from.display(),
                    e
                );
                continue;
            }
        };
        if metadata.is_symlink() {
            eprintln!(
                "kervan skills: skipping symlink in bundle: {}",
                from.display()
            );
            continue;
        }
        if metadata.is_dir() {
            copy_dir_bounded(&from, &to, depth + 1, copied)?;
        } else if metadata.is_file() {
            let new_total = copied.get().saturating_add(metadata.len());
            if new_total > COPY_MAX_TOTAL_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "skill bundle exceeds the 256 MiB copy budget (#460)",
                ));
            }
            copied.set(new_total);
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

/// The skills root the installer writes to: `<state root>/skills` (#372).
///
/// `None` when no state root resolves — the installer then refuses rather than
/// writing skills somewhere discovery will never scan (#669).
pub fn default_target() -> Option<PathBuf> {
    brand::state_dir("skills")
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
        // present + differs from the marker BUT equals the shipped content →
        // adopt (an interrupted run left the swap done and the marker stale).
        assert_eq!(
            decide(Some("bbb"), Some(&entry), "bbb", false),
            Decision::Adopt
        );
        // …and the adopt row requires a marker entry: an unmarked, identical
        // on-disk entry is still a user-authored conflict, never an adopt.
        assert_eq!(decide(Some("bbb"), None, "bbb", false), Decision::Conflict);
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
        // under the state root that discovery scans.
        match default_target() {
            Some(target) => assert!(target.ends_with("skills")),
            // No state root in this process: refusing is the contract.
            None => assert_eq!(crate::brand::home_opt(), None),
        }
    }

    #[test]
    fn utc_timestamp_is_sortable_and_path_safe() {
        let stamp = utc_timestamp();
        assert_eq!(stamp.len(), 16, "{stamp}");
        assert!(stamp.ends_with('Z'), "{stamp}");
        assert!(!stamp.contains(':'), "colons are illegal on Windows");
    }

    // ── #377: interruption, concurrency and empty sources ──────────────

    /// Directory skill with `files` numbered `scripts/*.txt` siblings, so a
    /// copy takes long enough to observe and a mixed tree is detectable.
    fn write_bulk_dir_skill(root: &Path, name: &str, body: &str, files: usize) {
        write_dir_skill(root, name, body);
        let scripts = root.join(name).join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        for index in 0..files {
            std::fs::write(
                scripts.join(format!("s{index:03}.txt")),
                format!("{body} file {index}\n"),
            )
            .unwrap();
        }
    }

    /// Entry names in `root` that look like this installer's temporaries.
    fn residue_entries(root: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| residue_owner(name).is_some())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn residue_detection_matches_only_installer_temporaries() {
        assert_eq!(residue_owner("alpha.kervan-stage-42"), Some(42));
        assert_eq!(residue_owner("beta.md.kervan-stage-42"), Some(42));
        assert_eq!(residue_owner("alpha.old-7"), Some(7));
        // Real skill names are never mistaken for temporaries.
        assert_eq!(residue_owner("alpha"), None);
        assert_eq!(residue_owner("image-generation"), None);
        assert_eq!(residue_owner("alpha.kervan-stage-x"), None);
    }

    // ── #390: the sweep only claims remnants it can prove are its own ──

    /// The managed set a run would compute for `source` with no marker yet.
    fn managed_for(source: &Path) -> HashSet<String> {
        managed_names(&read_source_skills(source).unwrap(), None)
    }

    #[test]
    fn residue_stem_is_the_entry_name_the_remnant_shadows() {
        // Directory-skill temporaries shadow the bare name; a flat skill's stage
        // entry carries the `.md` suffix the writer gives it.
        assert_eq!(residue_parts("alpha.kervan-stage-42"), Some(("alpha", 42)));
        assert_eq!(residue_parts("alpha.old-42"), Some(("alpha", 42)));
        assert_eq!(
            residue_parts("beta.md.kervan-stage-42"),
            Some(("beta.md", 42))
        );
        assert_eq!(residue_parts("alpha"), None);
        assert_eq!(residue_parts("alpha.old-x"), None);
    }

    #[test]
    fn a_residue_is_owned_only_when_its_stem_is_managed() {
        let managed: HashSet<String> = ["alpha".to_string(), "beta".to_string()]
            .into_iter()
            .collect();

        assert!(is_owned_residue("alpha.kervan-stage-42", &managed));
        assert!(is_owned_residue("alpha.old-42", &managed));
        // Flat skill: the stage entry is `<name>.md.kervan-stage-<pid>`.
        assert!(is_owned_residue("beta.md.kervan-stage-42", &managed));
        assert!(is_owned_residue("beta.old-42", &managed));

        // #390: these are operator skills that merely LOOK like leftovers.
        assert!(!is_owned_residue("foo.old-1234", &managed));
        assert!(!is_owned_residue("bar.md.kervan-stage-1234", &managed));
        // Not a remnant at all.
        assert!(!is_owned_residue("alpha", &managed));
    }

    #[test]
    fn unknown_stem_remnants_survive_a_sweep_and_are_not_reported() {
        let source = tempdir().unwrap();
        write_dir_skill(source.path(), "alpha", "alpha body");
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // Two operator skills whose names end in what the installer stamps on
        // its own temporaries: a directory called `foo.old-1234` and a flat
        // `bar.md.kervan-stage-1234`. Neither stem is managed by this run.
        let lookalike_dir = target.path().join("foo.old-1234");
        std::fs::create_dir_all(&lookalike_dir).unwrap();
        std::fs::write(lookalike_dir.join("SKILL.md"), "operator content\n").unwrap();
        let lookalike_file = target.path().join("bar.md.kervan-stage-1234");
        std::fs::write(&lookalike_file, "operator flat skill\n").unwrap();

        let managed = managed_for(source.path());
        let swept = sweep_residue(target.path(), &managed).unwrap();

        assert!(
            swept.is_empty(),
            "an unowned name must never be reported as swept: {swept:?}"
        );
        assert!(lookalike_dir.is_dir(), "operator directory skill deleted");
        assert!(lookalike_file.is_file(), "operator flat skill deleted");

        // And a real install run leaves them alone too.
        install_bundled(&request(source.path(), target.path())).unwrap();
        assert!(
            lookalike_dir.is_dir(),
            "install run deleted an unowned entry"
        );
        assert!(
            lookalike_file.is_file(),
            "install run deleted an unowned entry"
        );
    }

    #[test]
    fn known_stem_remnants_are_swept_and_reported() {
        let source = tempdir().unwrap();
        write_dir_skill(source.path(), "alpha", "alpha body");
        write_flat_skill(source.path(), "beta", "beta body");
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // A crashed run's garbage for names this run does manage.
        let foreign = std::process::id() + 1;
        let stage_dir = target.path().join(format!("alpha{}{foreign}", STAGE_INFIX));
        std::fs::create_dir_all(&stage_dir).unwrap();
        let flat_stage = target
            .path()
            .join(format!("beta.md{}{foreign}", STAGE_INFIX));
        std::fs::write(&flat_stage, "partial\n").unwrap();
        let displaced = target.path().join(format!("alpha{}{foreign}", OLD_INFIX));
        std::fs::create_dir_all(&displaced).unwrap();

        let swept = sweep_residue(target.path(), &managed_for(source.path())).unwrap();

        let mut names: Vec<String> = swept
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                format!("alpha{}{foreign}", STAGE_INFIX),
                format!("alpha{}{foreign}", OLD_INFIX),
                format!("beta.md{}{foreign}", STAGE_INFIX),
            ],
            "every owned remnant is swept (and each one logged)"
        );
        for path in &swept {
            assert!(!path.exists(), "{} survived the sweep", path.display());
        }
    }

    #[test]
    fn a_marker_name_is_managed_even_when_this_release_no_longer_ships_it() {
        let source = tempdir().unwrap();
        write_dir_skill(source.path(), "alpha", "alpha body");
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // Pretend a previous release installed `legacy` (recorded in the
        // marker) and this one dropped it: its remnant is still ours.
        let mut marker = read_marker_fail_soft(target.path()).unwrap();
        marker.skills.insert(
            "legacy".to_string(),
            BundledEntry {
                kind: SkillKind::Dir,
                sha256: "0".repeat(64),
            },
        );
        write_marker(target.path(), &marker).unwrap();

        let foreign = std::process::id() + 1;
        let remnant = target.path().join(format!("legacy{}{foreign}", OLD_INFIX));
        std::fs::create_dir_all(&remnant).unwrap();

        let managed = managed_names(
            &read_source_skills(source.path()).unwrap(),
            read_marker_fail_soft(target.path()).as_ref(),
        );
        assert!(managed.contains("legacy"));
        let swept = sweep_residue(target.path(), &managed).unwrap();

        assert_eq!(swept, vec![remnant.clone()]);
        assert!(!remnant.exists());
    }

    #[cfg(unix)]
    #[test]
    fn lock_contention_is_bounded_and_names_the_lock_path() {
        let target = tempdir().unwrap();
        let held = SkillsLock::acquire(target.path()).unwrap();
        assert!(lock_path(target.path()).is_file(), "lock file created");

        let error =
            SkillsLock::acquire_within(target.path(), std::time::Duration::from_millis(120))
                .expect_err("a held lock must not be granted");
        assert!(
            error.to_string().contains(LOCK_FILE_NAME),
            "the error must name the lock path: {error}"
        );

        // Released → the same call succeeds again (no stale state).
        drop(held);
        SkillsLock::acquire_within(target.path(), std::time::Duration::from_millis(120))
            .expect("lock is available again once released");
    }

    #[test]
    fn crashed_stage_is_never_the_visible_skill_and_residue_is_swept() {
        let source = tempdir().unwrap();
        write_bulk_dir_skill(source.path(), "alpha", "v1", 3);
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        // Simulate a run that died mid-swap: a half-written stage (truncated
        // SKILL.md, no sibling scripts) plus a displaced old tree, both stamped
        // with a pid that is not ours.
        let foreign = std::process::id() + 1;
        let stage = target.path().join(format!("alpha{}{foreign}", STAGE_INFIX));
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("SKILL.md"), "---\nname: alpha\n").unwrap();
        let displaced = target.path().join(format!("alpha{}{foreign}", OLD_INFIX));
        std::fs::create_dir_all(&displaced).unwrap();
        std::fs::write(displaced.join("SKILL.md"), "stale tree\n").unwrap();
        assert_eq!(residue_entries(target.path()).len(), 2, "fixture staged");

        // Next release: an unmodified installer copy is upgraded in place.
        write_bulk_dir_skill(source.path(), "alpha", "v2", 3);
        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(outcome_of(&report, "alpha"), Outcome::Installed);
        // The visible skill is exactly the shipped tree — not the truncated
        // stage, not the displaced tree.
        assert_eq!(
            hash_skill(&target.path().join("alpha")).unwrap().unwrap(),
            hash_skill(&source.path().join("alpha")).unwrap().unwrap()
        );
        let visible = std::fs::read_to_string(target.path().join("alpha/SKILL.md")).unwrap();
        assert!(visible.contains("v2"), "{visible}");
        assert!(
            target.path().join("alpha/scripts/s000.txt").is_file(),
            "the full tree is present, not the truncated stage"
        );
        // And the crash's garbage is gone instead of accumulating forever.
        assert!(
            residue_entries(target.path()).is_empty(),
            "residue left behind: {:?}",
            residue_entries(target.path())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_live_skill_is_never_observed_partially_written() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let source = tempdir().unwrap();
        write_bulk_dir_skill(source.path(), "alpha", "v1", 300);
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        let alpha = target.path().join("alpha");
        let old_body = std::fs::read(alpha.join("SKILL.md")).unwrap();

        write_bulk_dir_skill(source.path(), "alpha", "v2", 300);
        let new_body = std::fs::read(source.path().join("alpha/SKILL.md")).unwrap();
        let new_hash = hash_skill(&source.path().join("alpha")).unwrap().unwrap();
        assert_ne!(old_body, new_body, "fixture must really differ");

        // Two observables a reader can trust, unlike a path-walk hash (which
        // can itself straddle a rename):
        //   * a directory's entry list is either complete or the open fails —
        //     nothing ever writes files INTO a live skill directory, so a live
        //     `scripts/` always holds all 300 entries;
        //   * a live `SKILL.md` is one complete file, old or new, never a
        //     truncated prefix of either.
        // Both were violated by the pre-#377 remove-then-copy-in-place.
        let violations: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = {
            let violations = Arc::clone(&violations);
            let stop = Arc::clone(&stop);
            let alpha = alpha.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    // Identity-check the sample. `read_dir` is lazy: on APFS a
                    // 300-entry dir needs several getdirentries calls, so an fd
                    // opened on the displaced `.old-<pid>` tree can observe 299
                    // while that tree is being deleted. Only trust the count
                    // when the path still resolves to the same inode before and
                    // after the walk; an inode change means an atomic swap was
                    // in flight, not a partially written live skill.
                    use std::os::unix::fs::MetadataExt;
                    let scripts = alpha.join("scripts");
                    let identity = || {
                        std::fs::symlink_metadata(&scripts)
                            .ok()
                            .map(|m| (m.dev(), m.ino()))
                    };
                    let before = identity();
                    if let Ok(entries) = std::fs::read_dir(&scripts) {
                        let count = entries.filter_map(Result::ok).count();
                        if before.is_some() && before == identity() && count != 300 {
                            let msg = format!("live scripts/ held {count} of 300 files");
                            violations.lock().unwrap().push(msg);
                        }
                    }
                    if let Ok(bytes) = std::fs::read(alpha.join("SKILL.md")) {
                        if bytes != old_body && bytes != new_body {
                            violations
                                .lock()
                                .unwrap()
                                .push("live SKILL.md was neither version".to_string());
                        }
                    }
                }
            })
        };

        let report = install_bundled(&request(source.path(), target.path())).unwrap();
        stop.store(true, Ordering::Relaxed);
        watcher.join().unwrap();

        assert_eq!(outcome_of(&report, "alpha"), Outcome::Installed);
        let violations = violations.lock().unwrap();
        assert!(violations.is_empty(), "{}", violations.join("; "));
        assert_eq!(
            hash_skill(&alpha).unwrap().unwrap(),
            new_hash,
            "the swap ends on the new version"
        );
        assert!(
            residue_entries(target.path()).is_empty(),
            "residue left behind: {:?}",
            residue_entries(target.path())
        );
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_installs_of_different_content_end_on_exactly_one_version() {
        let source_a = tempdir().unwrap();
        write_bulk_dir_skill(source_a.path(), "alpha", "a file", 300);
        write_bulk_dir_skill(source_a.path(), "beta", "a file", 300);
        let source_b = tempdir().unwrap();
        write_bulk_dir_skill(source_b.path(), "alpha", "b file", 300);
        write_bulk_dir_skill(source_b.path(), "beta", "b file", 300);
        let hash_a = hash_skill(&source_a.path().join("alpha")).unwrap().unwrap();
        let hash_b = hash_skill(&source_b.path().join("alpha")).unwrap().unwrap();
        assert_ne!(hash_a, hash_b, "fixture must really differ");

        let target = tempdir().unwrap();
        // Several rounds, each with a small stagger so the two copies really do
        // overlap in time: without the install lock these interleave and leave
        // a tree that hashes to neither version.
        for round in 0..4 {
            let spawn = |source: PathBuf| {
                let target = target.path().to_path_buf();
                std::thread::spawn(move || install_bundled(&request(&source, &target)))
            };
            let first = spawn(source_a.path().to_path_buf());
            std::thread::sleep(std::time::Duration::from_millis(1));
            let second = spawn(source_b.path().to_path_buf());
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();

            // Exactly one version, never an interleaving of the two.
            let final_hash = hash_skill(&target.path().join("alpha")).unwrap().unwrap();
            assert!(
                final_hash == hash_a || final_hash == hash_b,
                "concurrent installs produced a mixed tree (round {round})"
            );
            // ...and the marker agrees with the tree that won, so the next run
            // classifies it as installer-managed instead of an operator edit.
            let marker = read_marker_fail_soft(target.path()).unwrap();
            assert_eq!(
                marker.skills["alpha"].sha256, final_hash,
                "marker must describe the tree that is actually on disk (round {round})"
            );
            let beta_on_disk = hash_skill(&target.path().join("beta")).unwrap().unwrap();
            assert!(
                beta_on_disk == hash_skill(&source_a.path().join("beta")).unwrap().unwrap()
                    || beta_on_disk == hash_skill(&source_b.path().join("beta")).unwrap().unwrap(),
                "concurrent installs produced a mixed `beta` tree (round {round})"
            );
            assert!(
                residue_entries(target.path()).is_empty(),
                "residue left behind: {:?}",
                residue_entries(target.path())
            );
        }

        // No `--force` needed to recover: a verification install recognises the
        // entry as installer-managed (current or upgrade), never as an edit.
        let verify = install_bundled(&request(source_a.path(), target.path())).unwrap();
        let outcome = outcome_of(&verify, "alpha");
        assert!(
            outcome == Outcome::Current || outcome == Outcome::Installed,
            "verification install reported {outcome:?}: {}",
            verify.summary()
        );
        assert_eq!(verify.count(Outcome::Preserved), 0, "{}", verify.summary());
        assert_eq!(verify.count(Outcome::Conflict), 0, "{}", verify.summary());
    }

    #[test]
    fn empty_source_is_a_hard_error_and_leaves_the_marker_byte_identical() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        let marker_before = std::fs::read(marker_path(target.path())).unwrap();

        // An explicitly empty tree (packaging bug / wrong --source).
        let empty = tempdir().unwrap();
        let error = install_bundled(&request(empty.path(), target.path()))
            .expect_err("an empty source must not install");
        assert!(
            error.to_string().contains("contains no skills"),
            "message must explain the refusal: {error}"
        );

        assert_eq!(
            std::fs::read(marker_path(target.path())).unwrap(),
            marker_before,
            "the marker must be byte-identical after a refused run"
        );
        // The installed skills themselves are untouched too.
        assert!(target.path().join("alpha/SKILL.md").is_file());
        assert!(target.path().join("beta.md").is_file());

        // A tree with entries but no *skills* (no SKILL.md, no .md) is the same
        // case: still nothing to install.
        let junk = tempdir().unwrap();
        std::fs::create_dir_all(junk.path().join("not-a-skill")).unwrap();
        std::fs::write(junk.path().join("notes.txt"), "ignored").unwrap();
        install_bundled(&request(junk.path(), target.path()))
            .expect_err("a skill-less source must not install");
        assert_eq!(
            std::fs::read(marker_path(target.path())).unwrap(),
            marker_before
        );
    }

    #[test]
    fn a_refused_empty_source_keeps_the_installed_set_installer_managed() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();

        let empty = tempdir().unwrap();
        install_bundled(&request(empty.path(), target.path())).expect_err("refused");

        // The next real run still sees the entries as installer-managed: the
        // `{}` marker an unguarded run would have written is what used to turn
        // every one of them into a permanent `conflict`.
        let report = install_bundled(&request(source.path(), target.path())).unwrap();
        assert_eq!(outcome_of(&report, "alpha"), Outcome::Current);
        assert_eq!(outcome_of(&report, "beta"), Outcome::Current);
        assert_eq!(report.count(Outcome::Conflict), 0, "{}", report.summary());
        assert_eq!(report.count(Outcome::Preserved), 0, "{}", report.summary());

        // ...and the provenance layer still tags them `builtin`.
        assert!(bundled_names(target.path()).contains("alpha"));
        assert!(bundled_names(target.path()).contains("beta"));
    }

    // ── #379: marker self-heal after an interrupted install ────────────

    #[test]
    fn interrupted_install_self_heals_marker_instead_of_reporting_preserved() {
        let source = bundled_source();
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        let marker_v1 = read_marker_fail_soft(target.path()).unwrap();

        // Next release: new alpha body. The run gets as far as renaming the new
        // tree into place, then dies BEFORE `write_marker` — so the disk holds
        // the v2 shipped content while the marker still holds the v1 digest.
        write_dir_skill(source.path(), "alpha", "alpha body v2");
        let installed_alpha = target.path().join("alpha");
        remove_existing(&installed_alpha).unwrap();
        copy_dir(&source.path().join("alpha"), &installed_alpha).unwrap();
        write_marker(target.path(), &marker_v1).expect("re-state the pre-crash marker");

        let shipped_v2 = hash_skill(&source.path().join("alpha")).unwrap().unwrap();
        let on_disk_v2 = hash_skill(&installed_alpha).unwrap().unwrap();
        assert_eq!(on_disk_v2, shipped_v2, "the swap completed on disk");
        assert_ne!(
            marker_v1.skills["alpha"].sha256, on_disk_v2,
            "the marker must be stale for this test to mean anything"
        );

        let skill_mtime_before = std::fs::metadata(installed_alpha.join("SKILL.md"))
            .unwrap()
            .modified()
            .unwrap();

        // The self-heal: nothing is copied, the shipped digest is recorded, and
        // the run reports `current` instead of `preserved`.
        let healed = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(
            outcome_of(&healed, "alpha"),
            Outcome::Current,
            "{}",
            healed.summary()
        );
        assert_eq!(healed.count(Outcome::Preserved), 0, "{}", healed.summary());
        assert_eq!(
            healed
                .skills
                .iter()
                .find(|skill| skill.name == "alpha")
                .and_then(|skill| skill.sha256.clone()),
            Some(shipped_v2.clone()),
            "the report carries the shipped digest"
        );
        // Disk untouched...
        assert_eq!(
            std::fs::metadata(installed_alpha.join("SKILL.md"))
                .unwrap()
                .modified()
                .unwrap(),
            skill_mtime_before,
            "an adopt must not rewrite the skill"
        );
        // ...and the marker now records what is actually installed.
        assert_eq!(
            read_marker_fail_soft(target.path()).unwrap().skills["alpha"].sha256,
            shipped_v2
        );

        // A following release upgrades normally — no longer frozen behind a
        // spurious `preserved`.
        write_dir_skill(source.path(), "alpha", "alpha body v3");
        let upgraded = install_bundled(&request(source.path(), target.path())).unwrap();
        assert_eq!(
            outcome_of(&upgraded, "alpha"),
            Outcome::Installed,
            "{}",
            upgraded.summary()
        );
        assert_eq!(
            upgraded.count(Outcome::Preserved),
            0,
            "{}",
            upgraded.summary()
        );
        let v3_on_disk = std::fs::read_to_string(installed_alpha.join("SKILL.md")).unwrap();
        assert!(v3_on_disk.contains("alpha body v3"), "{v3_on_disk}");
        assert_eq!(
            read_marker_fail_soft(target.path()).unwrap().skills["alpha"].sha256,
            hash_skill(&installed_alpha).unwrap().unwrap()
        );
    }

    #[test]
    fn user_authored_skill_identical_to_shipped_is_still_conflict() {
        let source = bundled_source();
        let shipped_alpha = hash_skill(&source.path().join("alpha")).unwrap().unwrap();

        // (a) No marker at all, and the user's entry is byte-identical to the
        // shipped skill: proximity to the shipped bytes must never be read as
        // "the installer probably put that there".
        let target = tempdir().unwrap();
        let user_alpha = target.path().join("alpha");
        copy_dir(&source.path().join("alpha"), &user_alpha).unwrap();
        assert_eq!(
            hash_skill(&user_alpha).unwrap().unwrap(),
            shipped_alpha,
            "the fixture must be byte-identical to the shipped skill"
        );

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(
            outcome_of(&report, "alpha"),
            Outcome::Conflict,
            "{}",
            report.summary()
        );
        let alpha_report = report
            .skills
            .iter()
            .find(|skill| skill.name == "alpha")
            .unwrap();
        assert_eq!(alpha_report.sha256, None, "nothing was adopted");
        assert_eq!(alpha_report.backup_path, None, "nothing was written");
        // The user's tree is still exactly what it was...
        assert_eq!(
            hash_skill(&user_alpha).unwrap().unwrap(),
            shipped_alpha,
            "the user's tree must be untouched"
        );
        // ...the name is not in the marker, and no backup was taken.
        let marker = read_marker_fail_soft(target.path()).unwrap();
        assert!(
            !marker.skills.contains_key("alpha"),
            "a conflict must not be recorded: {:?}",
            marker.skills.keys().collect::<Vec<_>>()
        );
        assert!(!bundled_names(target.path()).contains("alpha"));
        assert!(!target.path().join(BACKUP_DIR_NAME).exists());
        // The rest of the run still installs normally.
        assert_eq!(outcome_of(&report, "beta"), Outcome::Installed);

        // (b) A marker that simply does not list the name behaves the same,
        // even though every other entry is installer-managed.
        let target = tempdir().unwrap();
        install_bundled(&request(source.path(), target.path())).unwrap();
        let mut without_alpha = read_marker_fail_soft(target.path()).unwrap();
        without_alpha.skills.remove("alpha");
        write_marker(target.path(), &without_alpha).unwrap();

        let report = install_bundled(&request(source.path(), target.path())).unwrap();

        assert_eq!(
            outcome_of(&report, "alpha"),
            Outcome::Conflict,
            "{}",
            report.summary()
        );
        assert_eq!(
            outcome_of(&report, "beta"),
            Outcome::Current,
            "{}",
            report.summary()
        );
        assert_eq!(
            hash_skill(&target.path().join("alpha")).unwrap().unwrap(),
            shipped_alpha
        );
        assert!(
            !read_marker_fail_soft(target.path())
                .unwrap()
                .skills
                .contains_key("alpha"),
            "an unmarked entry is never adopted into the marker"
        );
    }
}
