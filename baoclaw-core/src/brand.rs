//! Brand single source of truth (rebrand Phase A, ADR #228).
//!
//! Phase A pins the CURRENT brand values — every constant below carries the
//! "baoclaw" string and every rewired site renders byte-identical output.
//! Phase B flips the values in THIS FILE only; consumers re-derive
//! automatically. Raw literals outside this module are marked
//! `// brand-literal (Phase B)` where they were catalogued (audit §3);
//! the pin test at the bottom keeps derived prefixes consistent with
//! [`URN_NAMESPACE`] so a half-flip cannot merge silently.

use std::path::PathBuf;

/// Product brand name.
pub const BRAND_NAME: &str = "baoclaw";

/// Per-user home directory name (under `$HOME`/`$USERPROFILE`).
pub const HOME_DIR_NAME: &str = ".baoclaw";

/// Prefix for every brand-owned environment variable.
pub const ENV_PREFIX: &str = "BAOCLAW_";

/// Fixed IPC socket file name (Linux: flat under `$XDG_RUNTIME_DIR`).
pub const SOCKET_NAME: &str = "baoclaw.sock";

/// URN namespace root every identity-bearing URN is built on.
pub const URN_NAMESPACE: &str = "urn:baoclaw:";

/// Node-identity URN prefix (`{URN_NAMESPACE}node:`).
pub const NODE_URN_PREFIX: &str = "urn:baoclaw:node:";

/// Catalog artifact URN prefix (`{URN_NAMESPACE}artifact:`).
pub const ARTIFACT_URN_PREFIX: &str = "urn:baoclaw:artifact:";

/// RFC 6763 DNS-SD service type for the distributed fleet mesh.
pub const MDNS_SERVICE_TYPE: &str = "_baoclaw-mesh._tcp.local.";

/// Core daemon binary name (`[[bin]]` in Cargo.toml, install/deploy scripts).
pub const BIN_CORE: &str = "baoclaw-core";

/// Team CLI binary name.
pub const BIN_TEAM: &str = "bao-team";

/// Builds a brand-namespaced environment variable name: `env("HOME")`
/// resolves to `BAOCLAW_HOME`.
pub fn env(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// Brand home root: the `BAOCLAW_HOME` override when set (trimmed; blank
/// falls through — issue #181 semantics, mirrored by the TS `brandHome()`
/// helper), else `HOME_DIR_NAME` under the user home.
pub fn home() -> PathBuf {
    if let Some(override_dir) = normalized_env_dir(std::env::var(env("HOME")).ok()) {
        return PathBuf::from(override_dir);
    }
    let user_home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(user_home).join(HOME_DIR_NAME)
}

/// Builds a namespaced URN head for a sub-namespace: `urn("node")` yields
/// `urn:baoclaw:node:` (the trailing colon is supplied here, so callers pass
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
        // Value pins — the OLD brand strings, verbatim (Phase B flips here).
        assert_eq!(BRAND_NAME, "baoclaw");
        assert_eq!(HOME_DIR_NAME, ".baoclaw");
        assert_eq!(ENV_PREFIX, "BAOCLAW_");
        assert_eq!(SOCKET_NAME, "baoclaw.sock");
        assert_eq!(URN_NAMESPACE, "urn:baoclaw:");
        assert_eq!(NODE_URN_PREFIX, "urn:baoclaw:node:");
        assert_eq!(ARTIFACT_URN_PREFIX, "urn:baoclaw:artifact:");
        assert_eq!(MDNS_SERVICE_TYPE, "_baoclaw-mesh._tcp.local.");
        assert_eq!(BIN_CORE, "baoclaw-core");
        assert_eq!(BIN_TEAM, "bao-team");

        // Derived prefixes must stay consistent with the namespace root, so a
        // half-flip (root swapped, prefix forgotten) cannot merge silently.
        assert_eq!(NODE_URN_PREFIX, urn("node"));
        assert_eq!(ARTIFACT_URN_PREFIX, urn("artifact"));

        // env() helper resolves the OLD prefix.
        assert_eq!(env("HOME"), "BAOCLAW_HOME");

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

        // home() default: HOME_DIR_NAME under the user home. The BAOCLAW_HOME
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
}
