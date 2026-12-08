// The persisted side of the workspace trust gate: canonical workspace
// resolution, the SHA-256 registry key, origin-remote bookkeeping, and the
// config-file lookup/grant/revoke operations. Persistence always goes
// through the global config helpers so every other config field survives.
// Beyond the 300-line guideline: the canonicalization rules and their
// hermetic registry suite (tests at the end, per repo convention) are one
// executable specification — splitting them would orphan the edge cases.

use super::{
    TrustDecision, TrustGrantVia, TrustScope, TrustedWorkspace, UntrustReason, TRUST_MODEL_VERSION,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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
    git_toplevel(&resolved, canonical_home().as_deref()).unwrap_or(resolved)
}

/// [`std::fs::canonicalize`] normalized to operator spelling: on Windows the
/// std call returns verbatim `\\?\`-prefixed paths, which would otherwise
/// leak into registry entries, audit records, the trust card, and
/// remediation text. Stripping is safe here because canonicalize output is
/// already normalized (no `.`/`..`, no forward slashes), so Win32
/// re-normalization of the plain spelling is a no-op; device paths other
/// than drive/UNC (`\\.\`, `\\?\Volume{…}`) keep their spelling. All trust
/// paths must resolve through this wrapper (never bare `std::fs::canonicalize`)
/// so grant-time and lookup-time digests stay comparable.
fn fs_canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(simplify_verbatim_prefix)
}

#[cfg(windows)]
fn simplify_verbatim_prefix(path: PathBuf) -> PathBuf {
    const VERBATIM: &str = r"\\?\";
    const VERBATIM_UNC: &str = r"\\?\UNC\";
    let raw = path.as_os_str().to_string_lossy();
    if let Some(rest) = raw.strip_prefix(VERBATIM_UNC) {
        // `\\?\UNC\server\share\rest` spells `\\server\share\rest`.
        let mut plain = String::with_capacity(rest.len() + 2);
        plain.push_str(r"\\");
        plain.push_str(rest);
        PathBuf::from(plain)
    } else if let Some(rest) = raw.strip_prefix(VERBATIM) {
        // Shape guard: only a `X:\...` drive path is verbatim-safe to strip;
        // any other verbatim form (`\\?\Volume{…}`) keeps its spelling.
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            PathBuf::from(rest)
        } else {
            path
        }
    } else {
        path
    }
}

#[cfg(not(windows))]
fn simplify_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Resolve symlinks for the deepest existing ancestor and re-append the
/// non-existent remainder, so a fresh (not-yet-created) workspace still
/// canonicalizes deterministically. Only a missing component falls through
/// to that fallback: other canonicalize errors (EACCES, ELOOP, ...) keep the
/// raw spelling instead of re-appending un-resolved parts.
fn resolve_existing_ancestors(abs: &Path) -> PathBuf {
    if let Ok(p) = fs_canonicalize(abs) {
        return p;
    }
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs.to_path_buf();
    let resolved = loop {
        match fs_canonicalize(&cur) {
            Ok(p) => break p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match cur.file_name().map(|n| n.to_os_string()) {
                    Some(name) => {
                        remainder.push(name);
                        cur.pop();
                    }
                    None => break cur,
                }
            }
            Err(_) => break cur,
        }
    };
    remainder
        .into_iter()
        .rev()
        .fold(resolved, |acc, seg| acc.join(seg))
}

/// User home directory (`$HOME`, falling back to `$USERPROFILE`), spelled
/// canonically when the filesystem allows. `None` means no home could be
/// resolved: [`git_toplevel`] then fails closed instead of dropping the
/// home-tree guard.
fn canonical_home() -> Option<PathBuf> {
    // Deliberately the *real* user home, not `brand::home_opt()`: this guards
    // the operator's home tree against one grant covering it wholesale, and
    // relocating kervan's state root with `KERVAN_HOME` must not relocate the
    // tree the guard protects (#669).
    let home = crate::brand::user_home_opt()?;
    Some(fs_canonicalize(&home).unwrap_or(home))
}

/// Nearest ancestor (including the path itself) holding a `.git` anchor —
/// directory for normal repos, file for worktrees and submodules. Pure path
/// walking, no subprocess, so it stays hermetic under tests.
///
/// Dotfiles-home guard: when the nearest anchor IS the user's home directory
/// (home-as-git-repo setups), a strictly nested path anchors to itself
/// instead — one grant for one project must never silently cover the whole
/// home tree (`~/.ssh`, `~/.kervan` included). A workspace AT home itself
/// still binds to home.
///
/// Fail-closed when no home can be resolved (`env -i`, cron, systemd): without
/// a home to compare against, an ancestor anchor cannot be proven safe, so a
/// strict ancestor is refused and the path anchors to itself. One grant then
/// covers only the path that was granted, never a wider tree.
fn git_toplevel(start: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let mut cur = start.to_path_buf();
    loop {
        if cur.join(".git").exists() {
            match home {
                Some(h) if cur != start && cur == h => return None,
                None if cur != start => return None,
                _ => return Some(cur),
            }
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// SHA-256 hex digest of the canonical path — the registry key. Hashes the
/// raw path bytes, so distinct non-UTF-8 spellings (legal on Linux) never
/// collapse into one digest.
pub fn path_sha256(canonical: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Strip userinfo (credentials) from a remote URL before it is persisted:
/// `https://user:token@host/repo.git` becomes `https://host/repo.git`. The
/// URL is only ever compared for equality, so the userinfo bytes are never
/// needed. scp-like remotes (`git@host:path`) have no password field and
/// stay as-is.
fn strip_remote_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    match rest.find('/') {
        Some(slash) => match rest[..slash].rfind('@') {
            Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
            None => url.to_string(),
        },
        None => url.to_string(),
    }
}

/// Origin URL of the workspace's `origin` remote, if one can be determined.
/// `None` covers not-a-repo, no origin, and git failures alike — callers
/// treat "unknown" conservatively when comparing against a recorded remote.
/// Credential-bearing userinfo is stripped before the URL leaves this
/// function (it lands verbatim in the global config, which `config.reload`
/// surfaces unmasked).
pub fn detect_git_remote(root: &Path) -> Option<String> {
    let out = crate::platform::process::std_command("git")
        .arg("-C")
        .arg(root)
        .args(["remote", "get-url", "origin"])
        .output()
        .inspect_err(|e| tracing::debug!(path = %root.display(), error = %e, "git remote failed"))
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let url = strip_remote_credentials(String::from_utf8_lossy(&out.stdout).trim());
    (!url.is_empty()).then_some(url)
}

/// Resolve a workspace path against the registry.
///
/// WARNING: the origin-URL comparison below is a coincidence check, not a
/// security boundary. `detect_git_remote` reads `.git/config` from the very
/// workspace being judged, so an attacker who swaps in a directory at the same
/// canonical path and preserves the recorded origin is treated as unchanged.
/// Trust is not bound to immutable identity here; do not rely on it to detect
/// a hostile swap.
///
/// Lookup order:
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
    crate::config::modify_config_file(config_path, |cfg| {
        cfg.trust_gate
            .trusted_workspaces
            .retain(|e| e.path_sha256 != entry.path_sha256);
        cfg.trust_gate.trusted_workspaces.push(entry);
        Ok(())
    })?;
    Ok(())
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
    // Stored digests are lowercase; normalize so an uppercase spelling
    // matches instead of silently reporting "no matching entry".
    let sha = if looks_like_sha {
        path_or_sha.to_ascii_lowercase()
    } else {
        path_sha256(&canonicalize(Path::new(path_or_sha)))
    };
    let mut removed = None;
    crate::config::modify_config_file(config_path, |cfg| {
        if let Some(idx) = cfg
            .trust_gate
            .trusted_workspaces
            .iter()
            .position(|e| e.path_sha256 == sha)
        {
            removed = Some(cfg.trust_gate.trusted_workspaces.remove(idx));
        }
        Ok(())
    })?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config_from;
    use std::process::Command;

    fn canon(p: &Path) -> PathBuf {
        fs_canonicalize(p).unwrap()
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

    /// Windows `fs::canonicalize` yields verbatim `\\?\` paths; the trust
    /// registry must spell every persisted/displayed path the way the
    /// operator does (regression: startup audit records carried
    /// `\\?\C:\...`, breaking `canonical_path`-based lookups and rendering).
    #[cfg(windows)]
    #[test]
    fn verbatim_prefix_is_stripped_to_operator_spelling() {
        // Pure-form cases, no filesystem needed.
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\C:\ws")),
            PathBuf::from(r"C:\ws")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\ws")),
            PathBuf::from(r"\\server\share\ws")
        );
        // Device paths other than drive/UNC keep their spelling.
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\.\PhysicalDrive0")),
            PathBuf::from(r"\\.\PhysicalDrive0")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\Volume{01234567-89ab}")),
            PathBuf::from(r"\\?\Volume{01234567-89ab}")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"C:\already\plain")),
            PathBuf::from(r"C:\already\plain")
        );

        // End-to-end: the canonical workspace never carries the verbatim
        // prefix and matches raw fs canonicalize at the plain spelling
        // (UNC-aware oracle, so a UNC %TEMP% fails only on real regressions).
        let tmp = tempfile::TempDir::new().unwrap();
        let c = canonicalize(tmp.path());
        assert!(
            !c.as_os_str().to_string_lossy().starts_with(r"\\?\"),
            "canonical path must not carry the verbatim prefix: {c:?}"
        );
        let raw = std::fs::canonicalize(tmp.path()).unwrap();
        assert_eq!(
            c.to_string_lossy(),
            simplify_verbatim_prefix(raw).to_string_lossy()
        );
    }

    #[test]
    fn dotfiles_home_anchor_does_not_swallow_subdirectories() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home_dir = tmp.path().join("home");
        std::fs::create_dir_all(home_dir.join(".git")).unwrap();
        let home = canon(&home_dir);
        let ws = home.join("projects").join("app");
        std::fs::create_dir_all(&ws).unwrap();

        // A strictly nested path must NOT anchor to the home repo: one grant
        // for one project can never cover the whole home tree.
        assert_eq!(git_toplevel(&ws, Some(&home)), None);
        // A workspace AT home itself still binds to home.
        assert_eq!(git_toplevel(&home, Some(&home)), Some(home.clone()));
        // Without any .git between the path and home, a normal repo inside
        // home binds to its own nearest anchor.
        let repo = home.join("code").join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(git_toplevel(&repo, Some(&home)), Some(canon(&repo)));
    }

    #[test]
    fn no_home_fails_closed_instead_of_anchoring_to_an_ancestor() {
        let tmp = crate::test_support::CanonTestDir::new();
        let repo = tmp.path().join("home-repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let nested = repo.join("projects").join("app");
        std::fs::create_dir_all(&nested).unwrap();

        // With no home to compare against, a strict ancestor must not become
        // the trust anchor: one grant could otherwise cover the whole tree.
        assert_eq!(git_toplevel(&nested, None), None);
        // `git_toplevel` returns `repo` verbatim; compare to it (Windows keeps `\\?\`).
        assert_eq!(git_toplevel(&repo, None), Some(repo.clone()));
        // Outside any repo, no anchor either way.
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(git_toplevel(&plain, None), None);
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
    fn remote_credentials_are_stripped_before_persisting() {
        assert_eq!(
            strip_remote_credentials("https://user:ghp_secret@host/repo.git"),
            "https://host/repo.git"
        );
        assert_eq!(
            strip_remote_credentials("ssh://git@host/group/repo.git"),
            "ssh://host/group/repo.git"
        );
        assert_eq!(
            strip_remote_credentials("https://host/repo.git"),
            "https://host/repo.git"
        );
        // scp-like remotes carry no password field.
        assert_eq!(
            strip_remote_credentials("git@host:group/repo.git"),
            "git@host:group/repo.git"
        );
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
    fn revoke_matches_uppercase_digest_spelling() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let ws = tmp.path().join("ws3");
        std::fs::create_dir_all(&ws).unwrap();
        upsert_entry_to(
            &cfg_path,
            build_entry(&ws, TrustScope::Full, TrustGrantVia::Cli),
        )
        .unwrap();
        let sha = load_config_from(&cfg_path).trust_gate.trusted_workspaces[0]
            .path_sha256
            .to_ascii_uppercase();
        let removed = revoke_from(&cfg_path, &sha).unwrap();
        assert!(
            removed.is_some(),
            "uppercase digest must match the stored key"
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
}
