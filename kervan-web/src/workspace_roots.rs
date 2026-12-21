//! Workspace-root containment ported from `gateways/web/src/workspaceRoots.ts`.
//!
//! The browser supplies `?cwd=` on the handshake; without a server-side
//! boundary a token holder could point the agent at `$HOME` or `~/.ssh`.
//! Roots are canonicalized and compared by segment — a string prefix would
//! accept `/work-evil` under `/work`. Private directories are refused by
//! policy even inside a root (#941). Precedence and containment mirror
//! `kervan-core/src/shared_client/web_roots.rs` (one admission model).

use std::path::{Path, PathBuf};

/// Env knob holding comma-separated absolute workspace roots.
pub const ALLOWED_ROOTS_ENV: &str = "KERVAN_WEB_ALLOWED_ROOTS";
/// Env knob installed launchers set when the allowed-roots knobs are unset.
pub const DEFAULT_ROOTS_ENV: &str = "KERVAN_WEB_DEFAULT_ROOTS";

/// Parse `--allowed-roots <csv>` (or `--allowed-roots=<csv>`) from CLI args.
pub fn parse_allowed_roots_flag(args: &[String]) -> Option<String> {
    for (i, arg) in args.iter().enumerate() {
        if arg == "--allowed-roots" {
            let next = args.get(i + 1)?;
            return (!next.starts_with("--")).then(|| next.clone());
        }
        if let Some(raw) = arg.strip_prefix("--allowed-roots=") {
            return Some(raw.to_owned());
        }
    }
    None
}

/// Split a comma-separated value into trimmed, non-empty entries.
pub fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Resolve symlinks; `None` means the path does not exist — callers fail closed.
pub fn canonicalize_path(candidate: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(candidate).ok()
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

fn canonicalize_entries(entries: &[String], warn: &dyn Fn(&str)) -> Vec<PathBuf> {
    let mut roots = Vec::new();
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

/// Inputs for [`resolve_allowed_roots`]; every source injected so tests never
/// touch process-wide environment.
pub struct ResolveAllowedRootsInput<'a> {
    pub cli_roots: Option<&'a str>,
    pub env_raw: Option<&'a str>,
    pub config_roots: &'a [String],
    pub launcher_default_raw: Option<&'a str>,
    pub fallback_cwd: &'a Path,
}

/// Precedence: CLI flag > env > config > launcher default > `[fallback_cwd]`.
pub fn resolve_allowed_roots(
    input: &ResolveAllowedRootsInput<'_>,
    warn: &dyn Fn(&str),
) -> Vec<PathBuf> {
    let candidates: Vec<String> = if let Some(raw) = non_blank(input.cli_roots) {
        split_csv(raw)
    } else if let Some(raw) = non_blank(input.env_raw) {
        split_csv(raw)
    } else if !input.config_roots.is_empty() {
        input
            .config_roots
            .iter()
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty())
            .collect()
    } else if let Some(raw) = non_blank(input.launcher_default_raw) {
        split_csv(raw)
    } else {
        vec![input.fallback_cwd.to_string_lossy().into_owned()]
    };
    canonicalize_entries(&candidates, warn)
}

/// Unified comparison form: strip Windows verbatim prefix, `\` → `/`, trim
/// trailing separators, lowercase only when the filesystem is case-insensitive.
fn comparable(path: &Path, case_insensitive: bool) -> String {
    let mut s = path.to_string_lossy().into_owned();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!("//{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_owned();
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

/// True when `candidate` is `root` itself or lives beneath it, by path segment.
pub fn is_within_root(candidate: &Path, root: &Path, case_insensitive: bool) -> bool {
    let p = comparable(candidate, case_insensitive);
    let r = comparable(root, case_insensitive);
    if r == "/" {
        return true;
    }
    if !p.starts_with(&r) {
        return false;
    }
    p.len() == r.len() || p.as_bytes()[r.len()] == b'/'
}

/// The Kervan state root via `brand_home::home_opt()`, the single source of
/// truth; a relocated root need not carry a dot to be protected (#669, #941).
pub fn kervan_state_root_opt() -> Option<PathBuf> {
    let raw = kervan_core::brand_home::home_opt()?;
    Some(canonicalize_path(&raw).unwrap_or(raw))
}

/// Never enroll dot-prefixed segments or the state root (#941); callers pass
/// canonical (symlink-resolved) paths.
pub fn is_sensitive_workspace(candidate: &Path, state_root: Option<&Path>) -> bool {
    if candidate
        .components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        return true;
    }
    state_root.is_some_and(|root| is_within_root(candidate, root, cfg!(windows)))
}

/// True when a canonical candidate is admissible: private-free and rooted.
pub fn is_allowed_workspace(
    candidate: &Path,
    allowed_roots: &[PathBuf],
    state_root: Option<&Path>,
) -> bool {
    !is_sensitive_workspace(candidate, state_root)
        && allowed_roots
            .iter()
            .any(|root| is_within_root(candidate, root, cfg!(windows)))
}

/// Refusal frame message (#952): names effective roots, never the client `?cwd=` (#941).
pub fn outside_roots_frame_message(allowed_roots: &[PathBuf]) -> String {
    let list = allowed_roots
        .iter()
        .map(|r| r.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    let list = if list.is_empty() { "(none set)" } else { &list };
    format!(
        "Workspace path is not in the gateway's allowed roots (allowed: {list}). Set {ALLOWED_ROOTS_ENV} or web.allowed_roots on the host, then retry."
    )
}

/// Production resolver: reads the real knobs and falls back to `cwd`.
pub fn resolve_gateway_roots(
    args: &[String],
    config_roots: &[String],
    fallback_cwd: &Path,
    warn: &dyn Fn(&str),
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

#[cfg(test)]
#[path = "workspace_roots_tests.rs"]
mod tests;
