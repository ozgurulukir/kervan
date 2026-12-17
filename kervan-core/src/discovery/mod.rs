// Discovery module — scans for skills, MCP servers, and plugins

use std::path::{Path, PathBuf};

use crate::brand;

#[cfg(test)]
#[path = "bounded_read_tests.rs"]
mod bounded_read_tests;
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
// daemon's own state-root resolver is [`brand::home_opt`] (`KERVAN_HOME` when
// set, trimmed, blank falls through; else `$HOME/.kervan`; `None` in an empty
// environment) — the same rule #348 moved cron/evolution/session state onto.
// These types give the whole discovery layer one shared, injectable
// resolution:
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
    /// ([`brand::home_opt`]) — note this already includes `HOME_DIR_NAME`, so a
    /// root-relative path is `<brand>/skills`, not `<brand>/.kervan/skills`.
    pub(crate) brand: Option<PathBuf>,
    /// Legacy pre-#371 base: the raw user home that `.kervan/…` hangs off.
    pub(crate) legacy: Option<PathBuf>,
}

impl UserHomes {
    /// Production resolution: [`brand::home_opt`] plus `$HOME` (respecting
    /// `USERPROFILE` the same way).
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

/// [`brand::home_opt`] for discovery (#371): `None` when neither `KERVAN_HOME`
/// nor a user home is set, in which case discovery adds no user root at all
/// rather than start scanning a cwd-relative `./.kervan` (#669).
fn brand_home_from_env() -> Option<PathBuf> {
    brand::home_opt()
}

/// Raw user home (`$HOME`, else `$USERPROFILE`) — the legacy pre-#371 base
/// that `.kervan/…` and `.agents/…` roots hang off.
fn user_home_from_env() -> Option<PathBuf> {
    brand::user_home_opt()
}

// ══════════════════════════════════════════════════════════════════════
// #1197 — bounded metadata reads
//
// Skill frontmatter, MCP configs and plugin manifests are metadata, never
// whole corpora. A FIFO (or a symlink to one) blocked `read_to_string`
// forever; an oversized file could exhaust the daemon. One shared reader
// checks the file type and cap before reading, then caps the read itself
// against a metadata/handle race.
// ══════════════════════════════════════════════════════════════════════

/// Hard cap on any single discovery metadata file (256 KiB).
pub(crate) const MAX_DISCOVERY_METADATA_BYTES: u64 = 256 * 1024;

/// Reads at most [`MAX_DISCOVERY_METADATA_BYTES`] from a regular file.
/// Non-regular files (FIFOs, directories, devices) and oversized files are
/// refused with `InvalidData` before any content read. Symlinks to regular
/// files still work; symlinks to FIFOs are refused by the metadata check.
pub(crate) async fn read_bounded_text(path: &Path) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;

    let meta = tokio::fs::metadata(path).await?;
    if !meta.file_type().is_file() || meta.len() > MAX_DISCOVERY_METADATA_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "discovery metadata must be a regular file within the size cap",
        ));
    }
    // O_NONBLOCK keeps a path swapped to a FIFO between the two metadata
    // checks from blocking the open; the handle check still rejects it.
    #[cfg(unix)]
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .await?;
    #[cfg(not(unix))]
    let file = tokio::fs::File::open(path).await?;
    let handle_meta = file.metadata().await?;
    if !handle_meta.file_type().is_file() || handle_meta.len() > MAX_DISCOVERY_METADATA_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "discovery metadata changed during open (non-regular or oversized)",
        ));
    }
    let mut content = String::new();
    file.take(MAX_DISCOVERY_METADATA_BYTES + 1)
        .read_to_string(&mut content)
        .await?;
    if content.len() as u64 > MAX_DISCOVERY_METADATA_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "discovery metadata exceeds the size cap",
        ));
    }
    Ok(content)
}
