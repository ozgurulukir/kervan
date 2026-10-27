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

/// Builds a brand-namespaced environment variable name: `env("HOME")`
/// resolves to `KERVAN_HOME`.
pub fn env(name: &str) -> String {
    format!("{ENV_PREFIX}{name}")
}

/// Brand home root: the `KERVAN_HOME` override when set (trimmed; blank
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
}
