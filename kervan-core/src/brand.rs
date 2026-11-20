//! Brand single source of truth (ADR #228).
//!
//! Every identity-bearing constant lives here; consumers re-derive their
//! strings from these values, so a future rename is a one-file edit. The pin
//! test at the bottom keeps derived prefixes consistent with
//! [`URN_NAMESPACE`] so a half-flip cannot merge silently.

use std::path::PathBuf;

/// Product brand name.
pub const BRAND_NAME: &str = "kervan";

/// Per-user home directory name (under `$HOME`/`$USERPROFILE`).
pub const HOME_DIR_NAME: &str = ".kervan";

/// Prefix for every brand-owned environment variable.
pub const ENV_PREFIX: &str = "KERVAN_";

/// Fixed IPC socket file name (Linux: flat under `$XDG_RUNTIME_DIR`).
pub const SOCKET_NAME: &str = "kervan.sock";

/// URN namespace root every identity-bearing URN is built on.
pub const URN_NAMESPACE: &str = "urn:kervan:";

/// Node-identity URN prefix (`{URN_NAMESPACE}node:`).
pub const NODE_URN_PREFIX: &str = "urn:kervan:node:";

/// Catalog artifact URN prefix (`{URN_NAMESPACE}artifact:`).
pub const ARTIFACT_URN_PREFIX: &str = "urn:kervan:artifact:";

/// RFC 6763 DNS-SD service type for the distributed fleet mesh.
pub const MDNS_SERVICE_TYPE: &str = "_kervan-mesh._tcp.local.";

/// Core daemon binary name (`[[bin]]` in Cargo.toml, install/deploy scripts).
pub const BIN_CORE: &str = "kervan-core";

/// Team CLI binary name.
pub const BIN_TEAM: &str = "kervan-team";

// ── Version composition ─────────────────────────────────────────

/// Git-describe build metadata captured at compile time by `build.rs`
/// (`KERVAN_BUILD_DESCRIBE`). Empty when git was unavailable — tarball and
/// non-repo builds then print the bare Cargo version, never fail.
pub const BUILD_DESCRIBE: &str = match option_env!("KERVAN_BUILD_DESCRIBE") {
    Some(describe) => describe,
    None => "",
};

/// Unified `--version` payload shared by the `kervan-core` and `kervan-team`
/// binaries: the Cargo (CalVer) version plus an optional git-describe build
/// suffix, e.g. `2026.11.0`, `2026.11.0+3.g1a2b3c4` (commits since the last
/// tag), `2026.11.0+3.g1a2b3c4-dirty` (modified worktree) or
/// `2026.11.0-dirty` (modified tree exactly at a tag). The suffix is
/// display-only; Cargo metadata is never touched.
pub fn display_version() -> String {
    compose_display_version(env!("CARGO_PKG_VERSION"), BUILD_DESCRIBE)
}

/// Pure version-string composition so the describe→suffix rules stay unit
/// testable (clean / `+N.g<sha>` / `-dirty` formatting).
///
/// Accepted ambiguity: a custom tag whose name itself looks like
/// `<x>-<count>-g<sha>` (e.g. `release-2-golden`) or ends in `-dirty` /
/// `-broken` is parsed by the same segment rules and can fabricate a suffix
/// on a clean tree. Unreachable under the `vYYYY.MM.MICRO` release-tag
/// convention; accepted for parse simplicity.
fn compose_display_version(base: &str, describe: &str) -> String {
    let describe = describe.trim();
    if describe.is_empty() {
        return base.to_string();
    }
    let mut segments: Vec<&str> = describe.split('-').collect();
    let mut tail = String::new();
    if let Some(last) = segments.last() {
        if *last == "dirty" || *last == "broken" {
            tail = format!("-{last}");
            segments.pop();
        }
    }
    let head = match segments.as_slice() {
        // Tagged describe `<tag>-<count>-g<sha>` (dashed tag names included):
        // commits-since-tag plus the short SHA is the meaningful part.
        [.., count, sha]
            if !count.is_empty()
                && count.bytes().all(|b| b.is_ascii_digit())
                && sha.len() > 1
                && sha.starts_with('g') =>
        {
            format!("+{count}.{sha}")
        }
        // Untagged repository (`--always`): a bare short SHA.
        [only] if !is_base_tag(only, base) && is_sha_like(only) => format!("+{only}"),
        // Exactly at a tag (or an unrecognized shape): the Cargo version is
        // the whole story.
        _ => String::new(),
    };
    format!("{base}{head}{tail}")
}

/// True when a lone describe segment is this exact version's tag, with or
/// without the conventional `v` prefix (then no suffix is warranted).
fn is_base_tag(candidate: &str, base: &str) -> bool {
    candidate == base || candidate == format!("v{base}")
}

/// True for hex-only short-SHA-shaped segments (the `--always` fallback).
fn is_sha_like(candidate: &str) -> bool {
    candidate.len() >= 4
        && candidate.len() <= 40
        && candidate.chars().all(|c| c.is_ascii_hexdigit())
}

/// Builds a brand-namespaced environment variable name: `env("HOME")`
/// resolves to `KERVAN_HOME`.
pub fn env(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// Brand home root: the `KERVAN_HOME` override when set (trimmed; blank
/// falls through — issue #181 semantics, mirrored by the TS `brandHome()`
/// helper), else `HOME_DIR_NAME` under the user home. Callers that seed
/// security-sensitive roots should use [`home_opt`] so an empty environment
/// seeds nothing instead of a relative `./.kervan`.
pub fn home() -> PathBuf {
    home_opt().unwrap_or_else(|| PathBuf::from(".").join(HOME_DIR_NAME))
}

/// Like [`home`], but `None` when neither `KERVAN_HOME` nor a user home
/// (`HOME`/`USERPROFILE`) can be resolved. Security-sensitive seeding must
/// use this: falling back to a relative `./.kervan` (or, worse, `/tmp`) would
/// pre-grant a path any local process can create or replace.
pub fn home_opt() -> Option<PathBuf> {
    home_opt_from(
        std::env::var(env("HOME")).ok(),
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
    )
}

/// Pure resolver behind [`home_opt`] — takes the raw env values so it can be
/// tested hermetically without mutating process-wide environment variables.
fn home_opt_from(
    override_value: Option<String>,
    home_value: Option<String>,
    userprofile_value: Option<String>,
) -> Option<PathBuf> {
    if let Some(dir) = normalized_env_dir(override_value) {
        return Some(PathBuf::from(dir));
    }
    home_value
        .or(userprofile_value)
        .map(|h| PathBuf::from(h).join(HOME_DIR_NAME))
}

/// Builds a namespaced URN head for a sub-namespace: `urn("node")` yields
/// `urn:kervan:node:` (the trailing colon is supplied here, so callers pass
/// the bare sub-namespace).
pub fn urn(ns: &str) -> String {
    format!("{URN_NAMESPACE}{ns}:")
}

/// Normalized home-dir env value: trimmed, empty/whitespace → `None`.
fn normalized_env_dir(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::{IndexCategory, IndexEntry};

    #[test]
    fn brand_module_is_single_source_of_truth() {
        // Value pins — the brand strings, verbatim.
        assert_eq!(BRAND_NAME, "kervan");
        assert_eq!(HOME_DIR_NAME, ".kervan");
        assert_eq!(ENV_PREFIX, "KERVAN_");
        assert_eq!(SOCKET_NAME, "kervan.sock");
        assert_eq!(URN_NAMESPACE, "urn:kervan:");
        assert_eq!(NODE_URN_PREFIX, "urn:kervan:node:");
        assert_eq!(ARTIFACT_URN_PREFIX, "urn:kervan:artifact:");
        assert_eq!(MDNS_SERVICE_TYPE, "_kervan-mesh._tcp.local.");
        assert_eq!(BIN_CORE, "kervan-core");
        assert_eq!(BIN_TEAM, "kervan-team");

        // Derived prefixes must stay consistent with the namespace root, so a
        // half-flip (root swapped, prefix forgotten) cannot merge silently.
        assert_eq!(NODE_URN_PREFIX, urn("node"));
        assert_eq!(ARTIFACT_URN_PREFIX, urn("artifact"));

        // env() helper resolves the brand prefix.
        assert_eq!(env("HOME"), "KERVAN_HOME");

        // The canonical catalog builder emits the namespace root, and the
        // validator accepts exactly what the builder produces.
        let built = IndexEntry::build_urn(IndexCategory::Artifact, "proj", "id");
        assert!(
            built.starts_with(URN_NAMESPACE),
            "builder URN {built} must carry the namespace root"
        );
        let (category, project, resource_id) = IndexEntry::parse_urn(&built)
            .expect("builder output must parse under the same namespace");
        assert_eq!(category, IndexCategory::Artifact);
        assert_eq!(project, "proj");
        assert_eq!(resource_id, "id");

        // home() default: HOME_DIR_NAME under the user home. The KERVAN_HOME
        // override is cleared hermetically for this assertion (save/restore,
        // same pattern as the config env tests).
        let saved = std::env::var(env("HOME")).ok();
        std::env::remove_var(env("HOME"));
        let default_home = home();
        if let Some(v) = saved {
            std::env::set_var(env("HOME"), v);
        }
        let rendered = default_home.to_string_lossy().to_string();
        assert!(
            rendered.ends_with(HOME_DIR_NAME),
            "default home '{rendered}' must end with {HOME_DIR_NAME}"
        );
    }

    #[test]
    fn version_composition_formats_describe_suffixes() {
        // No metadata (git-less tarball build): bare Cargo version.
        assert_eq!(compose_display_version("2026.11.0", ""), "2026.11.0");
        // Clean tree exactly at the release tag: no suffix, with/without `v`.
        assert_eq!(
            compose_display_version("2026.11.0", "v2026.11.0"),
            "2026.11.0"
        );
        assert_eq!(
            compose_display_version("2026.11.0", "2026.11.0"),
            "2026.11.0"
        );
        // N commits past a tag: `+<count>.g<sha>`.
        assert_eq!(
            compose_display_version("2026.11.0", "v2.1.0-24-g054b763"),
            "2026.11.0+24.g054b763"
        );
        // Dashed non-version tag names still resolve count+sha.
        assert_eq!(
            compose_display_version("2026.11.0", "tokens-v1-3-gdeadbee"),
            "2026.11.0+3.gdeadbee"
        );
        // Dirty tree past a tag: `-dirty` appended to the suffix.
        assert_eq!(
            compose_display_version("2026.11.0", "v2.1.0-24-g054b763-dirty"),
            "2026.11.0+24.g054b763-dirty"
        );
        // Dirty exactly at the release tag: `-dirty` alone.
        assert_eq!(
            compose_display_version("2026.11.0", "v2026.11.0-dirty"),
            "2026.11.0-dirty"
        );
        // Untagged repo (`--always`): bare SHA becomes the suffix.
        assert_eq!(
            compose_display_version("2026.11.0", "1a2b3c4"),
            "2026.11.0+1a2b3c4"
        );
        assert_eq!(
            compose_display_version("2026.11.0", "1a2b3c4-dirty"),
            "2026.11.0+1a2b3c4-dirty"
        );
        // Corrupted refs (`--broken`) degrade like dirty.
        assert_eq!(
            compose_display_version("2026.11.0", "v2026.11.0-broken"),
            "2026.11.0-broken"
        );
    }

    #[test]
    fn display_version_is_anchored_on_the_cargo_base() {
        // Display output always leads with the Cargo version; the describe
        // suffix, when present, only trails it.
        let rendered = display_version();
        let base = env!("CARGO_PKG_VERSION");
        assert!(
            rendered.starts_with(base),
            "display_version '{rendered}' must be anchored on the Cargo base '{base}'"
        );
    }

    #[test]
    fn home_opt_from_seeds_nothing_when_no_home_is_resolvable() {
        // Empty environment (systemd, `env -i`) must resolve to None so callers
        // seed no writable root instead of falling back to /tmp or ./.kervan.
        assert_eq!(home_opt_from(None, None, None), None);
        assert_eq!(home_opt_from(Some("   ".into()), None, None), None);
    }

    #[test]
    fn home_opt_from_honours_kervan_home_and_user_home() {
        assert_eq!(
            home_opt_from(Some("/relocated".into()), Some("/home/u".into()), None),
            Some(PathBuf::from("/relocated"))
        );
        assert_eq!(
            home_opt_from(None, Some("/home/u".into()), None),
            Some(PathBuf::from("/home/u").join(HOME_DIR_NAME))
        );
        assert_eq!(
            home_opt_from(None, None, Some("C:\\Users\\u".into())),
            Some(PathBuf::from("C:\\Users\\u").join(HOME_DIR_NAME))
        );
    }
}
