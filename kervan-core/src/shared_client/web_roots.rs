//! Web-gateway allowed-roots reconciliation for `projectsNew` (#952).
//!
//! The web gateway refuses any workspace outside its effective allowed roots.
//! Its full precedence (`workspaceRoots.ts::resolveAllowedRoots`) is
//! `--allowed-roots` argv > `KERVAN_WEB_ALLOWED_ROOTS` env > global
//! `web.allowed_roots` config > `KERVAN_WEB_DEFAULT_ROOTS` env > the
//! gateway's own cwd. The daemon cannot see another process's argv, so the
//! mirror here covers every tier EXCEPT `--allowed-roots` — a known gap: a
//! gateway started with the flag is predicted from the lower tiers and the
//! warning can then be wrong in either direction. The launcher-default tier
//! is derived rather than observed, because the installed launchers define
//! it as `${KERVAN_WEB_DEFAULT_ROOTS:-$HOME}` (operator env if set, else the
//! operator's home) — the same derivation `user_home_opt()` speaks. When no
//! mirrorable tier resolves at all (no env, no config list, no home), the
//! gateway is on its cwd fallback — which the daemon cannot know — and the
//! check is skipped silently. The trust gate accepting a project says
//! nothing about that admission gate, so `projects new --trust` could report
//! success for a workspace the web tab can never open; after the gate
//! accepts, the daemon resolves the mirrored root list and warns when the
//! new project sits outside every root. A source that resolves but yields
//! zero canonical roots (a typo like `web.allowed_roots: [""]`) mirrors the
//! gateway's refuse-everything behavior, so the warning fires with
//! "(none set)" instead of staying silent.
//!
//! `web.allowed_roots` is a Privileged, global-only config key
//! (`config_keys.rs`): the daemon's startup config is the sole authority, so
//! the roots here are read only from that config, never from a workspace
//! file. The warning names the fix instead of widening the gate itself —
//! auto-extending a privileged admission boundary would weaken it.

use std::path::{Path, PathBuf};

/// Env knob the gateway consults first (`workspaceRoots.ts::ALLOWED_ROOTS_ENV`).
pub(crate) const WEB_ALLOWED_ROOTS_ENV: &str = "KERVAN_WEB_ALLOWED_ROOTS";

/// Env knob installed launchers set as the last resort (`DEFAULT_ROOTS_ENV`).
pub(crate) const WEB_DEFAULT_ROOTS_ENV: &str = "KERVAN_WEB_DEFAULT_ROOTS";

/// The one production entry point: read the real knobs and log the warning.
/// `config_roots` is the global config's `web.allowed_roots` (already merged
/// with its `gateways.web` alias by `sync_gateways`).
pub(crate) fn warn_if_web_gateway_would_refuse(project: &Path, config_roots: &[String]) {
    let env_allowed = non_blank_env(WEB_ALLOWED_ROOTS_ENV);
    let env_default = non_blank_env(WEB_DEFAULT_ROOTS_ENV);
    let home = kervan_core::brand_home::user_home_opt().map(|p| p.to_string_lossy().to_string());
    let case_insensitive = cfg!(windows);
    if let Some(message) = web_roots_refusal_warning(
        project,
        env_allowed.as_deref(),
        config_roots,
        env_default.as_deref(),
        home.as_deref(),
        case_insensitive,
    ) {
        kervan_core::log_lifecycle!(warn, "[projects] WARNING: {message}");
    }
}

/// A trimmed env value, or `None` when unset or blank — the gateway treats a
/// blank value the same way, falling through to the next source.
fn non_blank_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `Some(message)` when the project was accepted but the web gateway's
/// effective roots cannot contain it; `None` when it is inside, or the check
/// cannot run (no mirrorable source resolved at all, project unresolvable).
/// Pure apart from `fs::canonicalize` on injected paths, so tests drive it
/// with tempdirs and never touch env or a real config.
fn web_roots_refusal_warning(
    project: &Path,
    env_allowed: Option<&str>,
    config_roots: &[String],
    env_default: Option<&str>,
    home_dir: Option<&str>,
    case_insensitive: bool,
) -> Option<String> {
    let roots = resolve_web_roots(env_allowed, config_roots, env_default, home_dir)?;
    let canonical = std::fs::canonicalize(project).ok()?;
    if roots
        .iter()
        .any(|root| path_is_within(&canonical, root, case_insensitive))
    {
        return None;
    }
    let list = if roots.is_empty() {
        "(none set)".to_string()
    } else {
        roots
            .iter()
            .map(|r| r.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(format!(
        "project was created and trusted, but the web gateway will refuse to open {}: \
         it is outside every allowed root (allowed: {list}). \
         Add the path to `web.allowed_roots` in the global config (or set {}) and restart the gateway.",
        canonical.display(),
        WEB_ALLOWED_ROOTS_ENV,
    ))
}

/// Effective roots in the mirrored precedence order, or `None` when no
/// mirrorable source resolves (`env_allowed` > `config_roots` >
/// launcher-default, itself `env_default` else `home_dir` — the installed
/// launchers' `${KERVAN_WEB_DEFAULT_ROOTS:-$HOME}`). A blank env value is
/// not a source, mirroring the gateway's own check. A source that resolves
/// but canonicalizes to zero entries still returns `Some(vec![])`: the
/// gateway in that spot refuses everything, so the caller must warn rather
/// than skip.
fn resolve_web_roots(
    env_allowed: Option<&str>,
    config_roots: &[String],
    env_default: Option<&str>,
    home_dir: Option<&str>,
) -> Option<Vec<PathBuf>> {
    let entries: Vec<String> = if let Some(raw) = env_allowed.filter(|v| !v.trim().is_empty()) {
        split_csv(raw)
    } else if !config_roots.is_empty() {
        config_roots
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect()
    } else {
        let raw = launcher_default_tier(env_default, home_dir)?;
        split_csv(&raw)
    };
    Some(canonicalize_roots(entries))
}

/// The launcher-default tier: an explicitly exported
/// `KERVAN_WEB_DEFAULT_ROOTS` wins; otherwise the launcher's `:-` default —
/// the operator's home — is the value a `kervan-web` launched through the
/// generated launcher would resolve. No env and no home means the tier does
/// not resolve here.
fn launcher_default_tier(env_default: Option<&str>, home_dir: Option<&str>) -> Option<String> {
    if let Some(raw) = env_default.filter(|v| !v.trim().is_empty()) {
        return Some(raw.trim().to_string());
    }
    home_dir
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Absolute entries only, resolved through `fs::canonicalize` and deduped —
/// the gateway drops non-existent roots the same way, so a root created later
/// must not be predicted as allowed today.
fn canonicalize_roots(entries: Vec<String>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let path = PathBuf::from(&entry);
        if !path.is_absolute() {
            continue;
        }
        if let Ok(canonical) = std::fs::canonicalize(&path) {
            if !roots.contains(&canonical) {
                roots.push(canonical);
            }
        }
    }
    roots
}

/// Containment decided the way the gateway decides it
/// (`workspaceRoots.ts::isWithinRoot`): segment-aware, so `/work-evil` is not
/// beneath `/work`, and the root itself counts as inside. Windows compares
/// case-insensitively over `\`-separated paths; POSIX is case-sensitive.
fn path_is_within(project: &Path, root: &Path, case_insensitive: bool) -> bool {
    let p = comparable(project, case_insensitive);
    let r = comparable(root, case_insensitive);
    if r == "/" {
        return true;
    }
    if !p.starts_with(&r) {
        return false;
    }
    p.len() == r.len() || p[r.len()..].starts_with('/')
}

/// Unified comparison form: Windows verbatim prefix stripped, `\` → `/`,
/// trailing slashes trimmed, lowercased only when the platform's filesystem
/// matches paths without case.
fn comparable(path: &Path, case_insensitive: bool) -> String {
    let mut s = path.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!("//{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    s = s.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if case_insensitive {
        s.to_lowercase()
    } else {
        s
    }
}

#[cfg(test)]
#[path = "web_roots_tests.rs"]
mod web_roots_tests;
