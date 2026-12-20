//! Shared workspace-root containment model for the daemon and web gateway.
//!
//! The web gateway admits a workspace only when it lives beneath one of its
//! effective allowed roots. This module owns the two primitives that decide
//! that containment so the daemon's mirrored check
//! (`shared_client/web_roots.rs`) and the gateway itself
//! (`kervan_web::workspace_roots`) cannot drift apart. Both pass their own
//! `case_insensitive` flag: POSIX compares bytes, Windows compares without
//! case and accepts either separator.

use std::path::Path;

/// Env knob the gateway consults first (`workspaceRoots.ts::ALLOWED_ROOTS_ENV`).
pub const WEB_ALLOWED_ROOTS_ENV: &str = "KERVAN_WEB_ALLOWED_ROOTS";

/// Env knob installed launchers set as the last resort (`DEFAULT_ROOTS_ENV`).
pub const WEB_DEFAULT_ROOTS_ENV: &str = "KERVAN_WEB_DEFAULT_ROOTS";

/// Containment decided the way the gateway decides it
/// (`workspaceRoots.ts::isWithinRoot`): segment-aware, so `/work-evil` is not
/// beneath `/work`, and the root itself counts as inside. Windows compares
/// case-insensitively over `\`-separated paths; POSIX is case-sensitive.
pub fn path_is_within(project: &Path, root: &Path, case_insensitive: bool) -> bool {
    let p = comparable(project, case_insensitive);
    let r = comparable(root, case_insensitive);
    if r == "/" {
        return true;
    }
    if !p.starts_with(&r) {
        return false;
    }
    p.len() == r.len() || p.as_bytes()[r.len()] == b'/'
}

/// Unified comparison form: Windows verbatim prefix stripped, `\` → `/`,
/// trailing slashes trimmed, lowercased only when the platform's filesystem
/// matches paths without case.
pub fn comparable(path: &Path, case_insensitive: bool) -> String {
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
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn knob_names_are_wire_contract() {
        assert_eq!(WEB_ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
        assert_eq!(WEB_DEFAULT_ROOTS_ENV, "KERVAN_WEB_DEFAULT_ROOTS");
    }

    #[test]
    fn segment_boundaries_and_root_itself() {
        let work = Path::new("/srv/work");
        assert!(path_is_within(&work.join("child"), work, false));
        assert!(path_is_within(work, work, false));
        assert!(!path_is_within(Path::new("/srv/work-evil"), work, false));
        assert!(path_is_within(
            Path::new("/srv/work"),
            Path::new("/"),
            false
        ));
    }

    #[test]
    fn windows_comparison_ignores_case_and_separator() {
        let project = PathBuf::from(r"C:\Users\Ozgur\Projects\kervan");
        let root = PathBuf::from("c:/users/ozgur");
        assert!(path_is_within(&project, &root, true));
        assert!(!path_is_within(&project, &root, false));
        let verbatim = PathBuf::from(r"\\?\C:\Users\ozgur\Projects\kervan");
        assert!(path_is_within(&verbatim, &root, true));
        assert_eq!(
            comparable(&PathBuf::from(r"C:\Users\ozgur\"), true),
            "c:/users/ozgur"
        );
    }
}
