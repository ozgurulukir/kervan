//! Workspace-root containment for the web gateway (`workspaceRoots.ts` port).
//!
//! A token holder could otherwise point `?cwd=` at `$HOME` or `~/.ssh`, then
//! offer to enroll that path globally. Roots are canonicalized (symlinks
//! resolved) and compared by path segment — a bare string prefix would accept
//! `/work-evil` under `/work`. Containment alone is not enough when a launcher
//! defaults the roots to `$HOME`: private directories are refused by policy.
//!
//! The containment primitive is the daemon's own (`kervan_core::web_roots`),
//! so gateway and daemon cannot drift apart (#1231).

use std::path::{Component, Path, PathBuf};

use kervan_core::brand_home;

pub use kervan_core::web_roots::{
    comparable, path_is_within, WEB_ALLOWED_ROOTS_ENV as ALLOWED_ROOTS_ENV,
    WEB_DEFAULT_ROOTS_ENV as DEFAULT_ROOTS_ENV,
};

/// Parse `--allowed-roots <csv>` (or `--allowed-roots=<csv>`) from CLI args.
pub fn parse_allowed_roots_flag(args: &[String]) -> Option<String> {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--allowed-roots" {
            let next = args.get(index + 1)?;
            return (!next.starts_with("--")).then(|| next.clone());
        }
        if let Some(value) = args[index].strip_prefix("--allowed-roots=") {
            return Some(value.to_owned());
        }
        index += 1;
    }
    None
}

/// All sources are injected so tests never read process env or real config.
pub struct ResolveAllowedRootsInput<'a> {
    pub cli_roots: Option<&'a str>,
    pub env_raw: Option<&'a str>,
    pub config_roots: &'a [String],
    pub launcher_default_raw: Option<&'a str>,
    pub fallback_cwd: &'a Path,
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Resolve in precedence order: CLI flag > `KERVAN_WEB_ALLOWED_ROOTS` env >
/// global `web.allowed_roots` config > `KERVAN_WEB_DEFAULT_ROOTS` env > cwd.
pub fn resolve_allowed_roots(
    input: &ResolveAllowedRootsInput<'_>,
    warn: &mut dyn FnMut(&str),
) -> Vec<PathBuf> {
    let entries: Vec<String> = match input.cli_roots.filter(|raw| !raw.trim().is_empty()) {
        Some(raw) => split_csv(raw),
        None => match input.env_raw.filter(|raw| !raw.trim().is_empty()) {
            Some(raw) => split_csv(raw),
            None if !input.config_roots.is_empty() => input
                .config_roots
                .iter()
                .map(|entry| entry.trim().to_owned())
                .filter(|entry| !entry.is_empty())
                .collect(),
            None => match input
                .launcher_default_raw
                .filter(|raw| !raw.trim().is_empty())
            {
                Some(raw) => split_csv(raw),
                None => vec![input.fallback_cwd.to_string_lossy().to_string()],
            },
        },
    };
    canonicalize_entries(&entries, warn)
}

fn canonicalize_entries(entries: &[String], warn: &mut dyn FnMut(&str)) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let path = Path::new(entry);
        if !path.is_absolute() {
            warn(&format!("ignoring non-absolute allowed root: {entry}"));
            continue;
        }
        match canonicalize_path(path) {
            Some(canonical) if !roots.contains(&canonical) => roots.push(canonical),
            Some(_) => {}
            None => warn(&format!("ignoring non-existent allowed root: {entry}")),
        }
    }
    roots
}

/// Resolve symlinks; `None` means the path does not exist — callers fail closed.
pub fn canonicalize_path(candidate: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(candidate).ok()
}

/// True when `candidate` is `root` itself or lives beneath it.
pub fn is_within_root(candidate: &Path, root: &Path) -> bool {
    path_is_within(candidate, root, cfg!(windows))
}

/// Production entry point: reads the real env knobs and resolves the roots.
pub fn resolve_gateway_roots(
    args: &[String],
    config_roots: &[String],
    fallback_cwd: &Path,
    warn: &mut dyn FnMut(&str),
) -> Vec<PathBuf> {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: parse_allowed_roots_flag(args).as_deref(),
            env_raw: env(ALLOWED_ROOTS_ENV).as_deref(),
            config_roots,
            launcher_default_raw: env(DEFAULT_ROOTS_ENV).as_deref(),
            fallback_cwd,
        },
        warn,
    )
}

/// The refusal frame names the effective roots so a half-upgraded gateway is
/// diagnosable; the refused client `?cwd=` is never echoed back (#952).
pub fn outside_roots_frame_message(allowed_roots: &[PathBuf]) -> String {
    let joined = allowed_roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let list = if joined.is_empty() {
        "(none set)".to_owned()
    } else {
        joined
    };
    format!(
        "Workspace path is not in the gateway's allowed roots (allowed: {list}). \
         Set {ALLOWED_ROOTS_ENV} or web.allowed_roots on the host, then retry."
    )
}

/// Parse a configured root list, falling back to the gateway's cwd.
pub fn load_allowed_roots(
    raw: Option<&str>,
    fallback_cwd: &Path,
    warn: &mut dyn FnMut(&str),
) -> Vec<PathBuf> {
    resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: raw,
            config_roots: &[],
            launcher_default_raw: None,
            fallback_cwd,
        },
        warn,
    )
}

/// The Kervan state root, canonical when it exists — `brand_home` is the
/// single source of truth (`KERVAN_HOME` else `~/.kervan`, #669/#941).
pub fn kervan_state_root_opt() -> Option<PathBuf> {
    let root = brand_home::home_opt()?;
    Some(canonicalize_path(&root).unwrap_or(root))
}

/// A directory the gateway must never enroll, even inside an allowed root:
/// any dot-prefixed segment (credentials/tool state) or the state root itself.
pub fn is_sensitive_workspace(canonical_candidate: &Path, state_root: Option<&Path>) -> bool {
    let dot_segment = canonical_candidate.components().any(|component| {
        matches!(component, Component::Normal(name) if name.to_string_lossy().starts_with('.'))
    });
    dot_segment || state_root.is_some_and(|root| is_within_root(canonical_candidate, root))
}

/// True when a canonical candidate is admissible: private-free and rooted.
pub fn is_allowed_workspace(
    canonical_candidate: &Path,
    allowed_roots: &[PathBuf],
    state_root: Option<&Path>,
) -> bool {
    !is_sensitive_workspace(canonical_candidate, state_root)
        && allowed_roots
            .iter()
            .any(|root| is_within_root(canonical_candidate, root))
}

#[cfg(test)]
#[path = "workspace_roots_tests.rs"]
mod tests;
