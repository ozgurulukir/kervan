// Discovery module — scans for skills, MCP servers, and plugins

use std::path::{Path, PathBuf};

use crate::brand;

pub mod frontmatter;
pub mod mcp_config;
pub mod mcp_config_tests;
pub mod plugins;
pub mod plugins_tests;
pub mod skills;
pub mod skills_tests;

// ══════════════════════════════════════════════════════════════════════
// #371 — user-scope discovery roots honour the brand home
//
// Skill/plugin/MCP discovery used to resolve the user home from raw `$HOME`
// only, so a daemon started with `KERVAN_HOME=/srv/kervan` silently read
// `$HOME/.kervan/...` and lost every relocated user-scope artifact. The
// daemon's own home resolver is [`brand::home()`] (`KERVAN_HOME` when set,
// trimmed, blank falls through; else `$HOME/.kervan`) — the helper #348
// moved cron/evolution/session state onto. These types give the whole
// discovery layer one shared, injectable resolution:
//
//   brand home root   `<KERVAN_HOME | $HOME/.kervan>/…`   ← scanned FIRST
//   legacy root       `$HOME/.kervan/…`                   ← compat, SECOND
//
// The legacy root is dropped when it resolves to the same directory as the
// brand home (the common `KERVAN_HOME`-unset case), so nothing is scanned
// twice and no bogus "shadowed by an earlier scan root" diagnostic is
// produced for a skill that was simply seen twice.
// ══════════════════════════════════════════════════════════════════════

/// One user-scope "kervan home" root to scan (#371).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KervanRoot {
    /// The root directory itself (`<home>` — callers append `skills/`,
    /// `plugins/`, `mcp.json`, …).
    pub(crate) path: PathBuf,
    /// `true` for the pre-#371 `$HOME/.kervan` compatibility root, so a
    /// caller can emit the one-line "move it" advisory.
    pub(crate) legacy: bool,
}

/// The pair of user homes one discovery scan resolves its user-scope roots
/// from (#371): the brand home and the legacy `$HOME` base.
///
/// Held as a value (never read from the environment inside the scan body) so
/// tests inject both without process-global `HOME`/`KERVAN_HOME` mutation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserHomes {
    /// Brand home: `KERVAN_HOME` when set, else `$HOME/.kervan`
    /// ([`brand::home`]) — note this already includes `HOME_DIR_NAME`, so a
    /// root-relative path is `<brand>/skills`, not `<brand>/.kervan/skills`.
    pub(crate) brand: Option<PathBuf>,
    /// Legacy pre-#371 base: the raw user home that `.kervan/…` hangs off.
    pub(crate) legacy: Option<PathBuf>,
}

impl UserHomes {
    /// Production resolution: [`brand::home`] plus `$HOME` (respecting
    /// `USERPROFILE` like [`brand::home`] does).
    pub(crate) fn from_env() -> Self {
        Self {
            brand: brand_home_from_env(),
            legacy: user_home_from_env(),
        }
    }

    /// Test-seam resolution: `home` is BOTH the legacy `$HOME` and the base
    /// of the brand home — exactly the `KERVAN_HOME`-unset shape. Injected
    /// scans therefore stay hermetic (the real environment is never read)
    /// and the two roots collapse into one, keeping the pre-#371 scan set.
    pub(crate) fn from_legacy_home(home: Option<&Path>) -> Self {
        Self {
            brand: home.map(|h| h.join(brand::HOME_DIR_NAME)),
            legacy: home.map(Path::to_path_buf),
        }
    }

    /// Explicit pair for tests that need a relocated brand home and a
    /// distinct legacy home at the same time (#371).
    #[cfg(test)]
    pub(crate) fn new(brand: Option<&Path>, legacy: Option<&Path>) -> Self {
        Self {
            brand: brand.map(Path::to_path_buf),
            legacy: legacy.map(Path::to_path_buf),
        }
    }

    /// User-scope roots in documented precedence order (#371): the brand
    /// home first, then the legacy `$HOME/.kervan` root — dropped when it
    /// canonicalizes to the same directory (no double scan, no bogus
    /// shadow diagnostic).
    pub(crate) fn kervan_roots(&self) -> Vec<KervanRoot> {
        let mut roots: Vec<KervanRoot> = Vec::with_capacity(2);
        if let Some(brand_home) = &self.brand {
            roots.push(KervanRoot {
                path: brand_home.clone(),
                legacy: false,
            });
        }
        if let Some(legacy_home) = &self.legacy {
            let legacy_root = legacy_home.join(brand::HOME_DIR_NAME);
            if !roots.iter().any(|root| same_root(&root.path, &legacy_root)) {
                roots.push(KervanRoot {
                    path: legacy_root,
                    legacy: true,
                });
            }
        }
        roots
    }
}

/// True when two scan roots are the same directory (#371 dedupe): byte
/// equality first (the `KERVAN_HOME`-unset case needs no syscall), then
/// canonical-path equality for symlinked or relatively-spelled duplicates.
/// A root that does not exist canonicalizes to `None` and is never assumed
/// to be a duplicate of a different spelling.
pub(crate) fn same_root(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// [`brand::home`] for discovery (#371), or `None` when neither `KERVAN_HOME`
/// nor a user home is set — in that (empty-environment) case
/// `brand::home()` yields a relative `./.kervan`, and discovery must add no
/// user root at all rather than start scanning the process cwd.
fn brand_home_from_env() -> Option<PathBuf> {
    let override_set = std::env::var(brand::env("HOME"))
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false);
    let user_home_set =
        std::env::var_os("HOME").is_some() || std::env::var_os("USERPROFILE").is_some();
    (override_set || user_home_set).then(brand::home)
}

/// Raw user home (`$HOME`, else `$USERPROFILE`) — the legacy pre-#371 base
/// that `.kervan/…` and `.agents/…` roots hang off.
fn user_home_from_env() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .map(PathBuf::from)
}
