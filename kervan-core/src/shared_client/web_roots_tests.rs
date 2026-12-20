//! Hermetic tests for the #952 web-roots reconciliation: tempdir-only paths,
//! no env mutation (env values are injected as `Option<&str>`), no real
//! `~/.kervan`.

use super::{
    launcher_default_tier, path_is_within, resolve_web_roots, web_roots_refusal_warning,
    WEB_ALLOWED_ROOTS_ENV, WEB_DEFAULT_ROOTS_ENV,
};
use kervan_core::web_roots::comparable;

use std::path::{Path, PathBuf};

/// A kept tempdir root (never deleted, never a real state root): each test
/// builds its own tree under a fresh one.
fn scratch_root() -> PathBuf {
    tempfile::tempdir().unwrap().keep()
}

fn mkdir(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The resolver canonicalizes roots; Windows canonicalize returns a `\\?\`
/// prefixed path, so compare against the same spelling on every host.
fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}

#[test]
fn knob_names_match_the_gateway_bundle() {
    // The CLI warns about the same knobs the gateway's launcher default and
    // refusal frame name; a rename on either side must fail loudly here.
    assert_eq!(WEB_ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
    assert_eq!(WEB_DEFAULT_ROOTS_ENV, "KERVAN_WEB_DEFAULT_ROOTS");
}

#[test]
fn resolution_follows_env_allowed_then_config_then_launcher_default() {
    let root = scratch_root();
    let env_dir = mkdir(&root, "env-roots");
    let cfg_dir = mkdir(&root, "cfg-roots");
    let default_dir = mkdir(&root, "default-roots");
    let home_dir = mkdir(&root, "home");
    let env_raw = env_dir.to_str().unwrap();
    let cfg_raw = cfg_dir.to_string_lossy().to_string();
    let default_raw = default_dir.to_str().unwrap();
    let home_raw = home_dir.to_str().unwrap();

    assert_eq!(
        resolve_web_roots(None, &[], None, None),
        None,
        "no mirrorable source: the gateway is on its cwd fallback, unknowable here"
    );
    assert_eq!(
        resolve_web_roots(None, &[], None, Some(home_raw)),
        Some(vec![canon(&home_dir)]),
        "no env and no config: the launcher default resolves to the operator home"
    );
    assert_eq!(
        resolve_web_roots(None, &[], Some(default_raw), Some(home_raw)),
        Some(vec![canon(&default_dir)]),
        "an exported KERVAN_WEB_DEFAULT_ROOTS beats the home default"
    );
    assert_eq!(
        resolve_web_roots(Some("   "), &[], None, Some(home_raw)),
        Some(vec![canon(&home_dir)]),
        "a blank env value is not a source: the next one resolves"
    );
    assert_eq!(
        resolve_web_roots(Some("   "), &[], None, None),
        None,
        "a blank env value with nothing behind it: no mirrorable source at all"
    );
    assert_eq!(
        resolve_web_roots(None, &[], Some(default_raw), None),
        Some(vec![canon(&default_dir)])
    );
    assert_eq!(
        resolve_web_roots(None, std::slice::from_ref(&cfg_raw), None, None),
        Some(vec![canon(&cfg_dir)])
    );
    assert_eq!(
        resolve_web_roots(Some(env_raw), &[cfg_raw], Some(default_raw), Some(home_raw)),
        Some(vec![canon(&env_dir)]),
        "the env source wins over config and launcher default"
    );
}

#[test]
fn launcher_default_tier_mirrors_the_launchers_interpolation() {
    assert_eq!(
        launcher_default_tier(Some(" /srv/work "), Some("/home/op")).as_deref(),
        Some("/srv/work"),
        "an exported (non-blank) env value wins, trimmed"
    );
    assert_eq!(
        launcher_default_tier(Some("   "), Some("/home/op")).as_deref(),
        Some("/home/op"),
        "a blank env value is treated as unset, exactly like the launcher's :-"
    );
    assert_eq!(
        launcher_default_tier(None, Some("/home/op")).as_deref(),
        Some("/home/op")
    );
    assert_eq!(
        launcher_default_tier(None, Some("  ")),
        None,
        "a blank home is no home: the tier does not resolve"
    );
    assert_eq!(launcher_default_tier(None, None), None);
}

#[test]
fn unusable_root_entries_mirror_the_gateway_s_refuse_everything() {
    let root = scratch_root();
    let real = mkdir(&root, "real-root");
    let raw = format!(
        "{}, relative/path, {},",
        real.to_str().unwrap(),
        root.join("missing").to_str().unwrap()
    );
    assert_eq!(
        resolve_web_roots(Some(&raw), &[], None, None),
        Some(vec![canon(&real)]),
        "non-absolute and non-existent entries never become predicted roots"
    );
    // A source that resolved but lost every entry: the gateway in that spot
    // refuses everything, so the mirror warns with "(none set)" rather than
    // predicting an admission that will not happen.
    let warning = web_roots_refusal_warning(&real, Some("relative/only"), &[], None, None, false)
        .expect("a resolved-but-empty source must warn, not stay silent");
    assert!(warning.contains("(none set)"), "{warning}");
}

#[test]
fn an_all_blank_config_list_warns_with_none_set() {
    let root = scratch_root();
    let project = mkdir(&root, "project");
    let warning = web_roots_refusal_warning(
        &project,
        None,
        &["".to_string(), "  ".to_string()],
        None,
        None,
        false,
    )
    .expect("the config tier resolved, so the gateway refuses everything and we warn");
    assert!(warning.contains("(none set)"), "{warning}");
}

#[test]
fn the_default_install_predicts_the_launcher_home_and_warns_outside_it() {
    let root = scratch_root();
    let home = mkdir(&root, "home");
    let project = mkdir(&root, "srv/project");
    let warning = web_roots_refusal_warning(
        &project,
        None,                         // no KERVAN_WEB_ALLOWED_ROOTS
        &[],                          // no web.allowed_roots in the global config
        None,                         // no exported KERVAN_WEB_DEFAULT_ROOTS
        Some(home.to_str().unwrap()), // the launcher's :- default
        false,
    )
    .expect("the #952 default-install case must warn");
    assert!(
        warning.contains(
            &std::fs::canonicalize(&project)
                .unwrap()
                .to_string_lossy()
                .to_string()
        ),
        "{warning}"
    );
    // A project under the launcher home stays silent.
    let inside = mkdir(&home, "project-inside");
    assert_eq!(
        web_roots_refusal_warning(
            &inside,
            None,
            &[],
            None,
            Some(home.to_str().unwrap()),
            false
        ),
        None,
        "a project under the launcher home is admitted"
    );
}

#[test]
fn a_project_inside_any_root_stays_silent() {
    let root = scratch_root();
    let allowed = mkdir(&root, "allowed");
    let nested = mkdir(&allowed, "deep");
    let project = mkdir(&nested, "project");
    assert_eq!(
        web_roots_refusal_warning(
            &project,
            Some(allowed.to_str().unwrap()),
            &[],
            None,
            None,
            false
        ),
        None,
        "a nested project is admitted and must not warn"
    );
    assert_eq!(
        web_roots_refusal_warning(
            &allowed,
            Some(allowed.to_str().unwrap()),
            &[],
            None,
            None,
            false
        ),
        None,
        "the root itself is the project path: inside"
    );
}

#[test]
fn an_outside_project_gets_a_warning_naming_the_fix() {
    let root = scratch_root();
    let allowed = mkdir(&root, "allowed");
    let project = mkdir(&root, "outside-project");
    let canonical_project = std::fs::canonicalize(&project).unwrap();
    let warning = web_roots_refusal_warning(
        &project,
        Some(allowed.to_str().unwrap()),
        &[],
        None,
        None,
        false,
    )
    .expect("an outside project must warn");
    assert!(
        warning.contains(&canonical_project.to_string_lossy().to_string()),
        "{warning}"
    );
    assert!(
        warning.contains(
            &std::fs::canonicalize(&allowed)
                .unwrap()
                .to_string_lossy()
                .to_string()
        ),
        "{warning}"
    );
    assert!(warning.contains("created and trusted"), "{warning}");
    assert!(warning.contains("web.allowed_roots"), "{warning}");
    assert!(warning.contains(WEB_ALLOWED_ROOTS_ENV), "{warning}");
    assert!(warning.contains("restart the gateway"), "{warning}");
}

#[test]
fn segment_boundaries_keep_lookalike_projects_outside() {
    let root = scratch_root();
    let work = mkdir(&root, "work");
    let evil = mkdir(&root, "work-evil");
    assert!(path_is_within(&work.join("child"), &work, false));
    assert!(
        !path_is_within(&evil, &work, false),
        "a bare string prefix would admit work-evil under work"
    );
}

#[test]
fn windows_containment_is_case_insensitive_and_separator_agnostic() {
    let project = PathBuf::from(r"C:\Users\Ozgur\Projects\kervan");
    let root = PathBuf::from("c:/users/ozgur");
    assert!(
        path_is_within(&project, &root, true),
        "Windows compares without case, over either separator"
    );
    assert!(
        !path_is_within(&project, &root, false),
        "POSIX comparison stays case-sensitive"
    );
    let verbatim = PathBuf::from(r"\\?\C:\Users\ozgur\Projects\kervan");
    assert!(
        path_is_within(&verbatim, &root, true),
        "the verbatim prefix fs::canonicalize adds on Windows must not break containment"
    );
    assert_eq!(
        comparable(&PathBuf::from(r"C:\Users\ozgur\"), true),
        "c:/users/ozgur",
        "trailing separators are trimmed before comparing"
    );
}

#[test]
fn a_missing_project_cannot_be_predicted() {
    let root = scratch_root();
    let allowed = mkdir(&root, "roots");
    let missing = root.join("no-such-project");
    assert_eq!(
        web_roots_refusal_warning(
            &missing,
            Some(allowed.to_str().unwrap()),
            &[],
            None,
            None,
            false
        ),
        None,
        "an unresolvable path is the gateway's missing-workspace case, not ours to warn on"
    );
}
