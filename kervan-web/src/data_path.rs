//! Which local paths the SmartUI live data channel may read.
//!
//! The policy — artifact allowlist, state-root containment and symlink refusal —
//! lives here so it is enforced identically on every read and on every watch
//! re-read. Port of `gateways/web/src/dataPath.ts` (#467, #535, #669).

use std::path::{Component, Path, PathBuf};

/// The readable artifacts, as root-relative POSIX paths under the state root.
/// Deliberately NOT servable: `config.json` (credentials), memory, sessions,
/// logs, mailbox stores, identity material. Deny by default (#467).
pub const DATA_ALLOWED_FILES: &[&str] = &["events/live.jsonl", "events/live.1.jsonl"];

/// Whether `resolved` is one of the enumerated readable artifacts. The
/// relative path is compared in POSIX form so the allowlist is
/// separator-independent; `false` for the root itself and anything outside it.
pub fn is_data_path_allowed(root: &Path, resolved: &Path) -> bool {
    is_data_path_allowed_in(root, resolved, DATA_ALLOWED_FILES)
}

/// Test seam: validate against an injected allowlist instead of the constant.
pub fn is_data_path_allowed_in(root: &Path, resolved: &Path, allowed: &[&str]) -> bool {
    let Ok(rel) = resolved.strip_prefix(root) else {
        return false;
    };
    if rel.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return false;
    }
    let key = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    !key.is_empty() && allowed.contains(&key.as_str())
}

/// Resolve the containment root, or `None` when no state root resolves (#669).
/// `brand_home` is the only resolver: an empty root would make the allowlist
/// relative to the gateway cwd, the exact fallback that resolver deletes.
pub fn resolve_data_root() -> Option<PathBuf> {
    kervan_core::brand_home::home_opt().map(|home| lexical_resolve(&home))
}

/// Resolve a spec-declared path to the absolute path to read, or `None` when it
/// leaves the root or follows a symlink. Returns the lexical path (not the
/// realpath) so the watch tracks the name the daemon rewrites. Root containment
/// only — the artifact allowlist is applied on top.
pub fn safe_data_path(root: &Path, p: &str, user_home: Option<&Path>) -> Option<PathBuf> {
    if p.is_empty() {
        return None;
    }
    let expanded = expand_tilde(p, user_home)?;
    let resolved = lexical_resolve(&expanded);
    let rel = match resolved.strip_prefix(root) {
        Ok(rel) => rel,
        Err(_) => return None,
    };

    // Refuse a symlink anywhere under the root (#535).
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(md) if md.file_type().is_symlink() => return None,
            Ok(_) => {}
            Err(_) => break, // absent — only the lexical check is available
        }
    }

    // The physical path must stay inside the root too: a dangling symlink
    // makes canonicalize throw, so fail closed there as well.
    let real = match std::fs::canonicalize(&resolved) {
        Ok(real) => real,
        Err(_) => {
            let is_link = std::fs::symlink_metadata(&resolved)
                .map(|md| md.file_type().is_symlink())
                .unwrap_or(false);
            return if is_link { None } else { Some(resolved) };
        }
    };
    let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if real.starts_with(&real_root) {
        Some(resolved)
    } else {
        None
    }
}

/// `~` / `~/…` expand against the operator home; `~someone` is refused.
fn expand_tilde(p: &str, user_home: Option<&Path>) -> Option<PathBuf> {
    if !p.starts_with('~') {
        return Some(PathBuf::from(p));
    }
    if p.len() > 1 && !matches!(p.as_bytes()[1], b'/' | b'\\') {
        return None;
    }
    let home = user_home?;
    Some(home.join(p[1..].trim_start_matches(['/', '\\'])))
}

/// Lexical `path.resolve`: normalise `.`/`..` without following symlinks.
fn lexical_resolve(p: &Path) -> PathBuf {
    let mut out = if p.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

#[cfg(test)]
#[path = "data_path_tests.rs"]
mod tests;
