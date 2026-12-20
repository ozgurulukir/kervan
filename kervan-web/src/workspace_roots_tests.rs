//! Hermetic tests: tempdir paths only, env relocated through `HomeEnv` where
//! the state root is exercised; never touches the operator's real ~/.kervan.

use super::*;
use kervan_core::brand_home::test_env::HomeEnv;
use std::fs;

fn scratch() -> tempfile::TempDir {
    // A non-dot prefix keeps the temp root from tripping the dot-segment
    // sensitivity check; is_sensitive_workspace takes a canonical path.
    tempfile::Builder::new()
        .prefix("kervan-web-")
        .tempdir()
        .unwrap()
}

fn mkdir(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir_all(&path).unwrap();
    canon(&path)
}

fn canon(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

fn no_warn(_: &str) {}

#[test]
fn knob_names_are_wire_contract() {
    assert_eq!(ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
    assert_eq!(DEFAULT_ROOTS_ENV, "KERVAN_WEB_DEFAULT_ROOTS");
}

#[test]
fn flag_parses_both_forms_and_ignores_unrelated_flags() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        parse_allowed_roots_flag(&args(&["--port", "1", "--allowed-roots", "/srv/a,/srv/b"])),
        Some("/srv/a,/srv/b".to_owned())
    );
    assert_eq!(
        parse_allowed_roots_flag(&args(&["--allowed-roots=/srv/c"])),
        Some("/srv/c".to_owned())
    );
    assert_eq!(parse_allowed_roots_flag(&args(&["--allowed-roots"])), None);
    assert_eq!(parse_allowed_roots_flag(&args(&["--host"])), None);
}

#[test]
fn precedence_is_cli_then_env_then_config_then_launcher_then_cwd() {
    let tmp = scratch();
    let cli = mkdir(tmp.path(), "cli");
    let env = mkdir(tmp.path(), "env");
    let cfg = mkdir(tmp.path(), "cfg");
    let default = mkdir(tmp.path(), "default");
    let cwd = mkdir(tmp.path(), "cwd");
    let cfg_raw = cfg.to_string_lossy().to_string();
    let resolve = |cli: Option<&str>, env: Option<&str>, cfg: &[String], def: Option<&str>| {
        resolve_allowed_roots(
            &ResolveAllowedRootsInput {
                cli_roots: cli,
                env_raw: env,
                config_roots: cfg,
                launcher_default_raw: def,
                fallback_cwd: &cwd,
            },
            &mut no_warn,
        )
    };

    assert_eq!(resolve(None, None, &[], None), vec![canon(&cwd)]);
    assert_eq!(
        resolve(None, None, &[], Some(default.to_str().unwrap())),
        vec![canon(&default)]
    );
    assert_eq!(
        resolve(None, None, std::slice::from_ref(&cfg_raw), None),
        vec![canon(&cfg)]
    );
    assert_eq!(
        resolve(
            None,
            Some(env.to_str().unwrap()),
            std::slice::from_ref(&cfg_raw),
            None
        ),
        vec![canon(&env)]
    );
    assert_eq!(
        resolve(
            Some(cli.to_str().unwrap()),
            Some(env.to_str().unwrap()),
            &[cfg_raw],
            None
        ),
        vec![canon(&cli)]
    );
    assert_eq!(
        resolve(None, Some("   "), &[], Some(default.to_str().unwrap())),
        vec![canon(&default)]
    );
}

#[test]
fn unusable_entries_are_dropped_and_warned() {
    let tmp = scratch();
    let real = mkdir(tmp.path(), "real");
    let mut warnings = Vec::new();
    let raw = format!(
        "{}, relative/path, {}",
        real.display(),
        tmp.path().join("missing").display()
    );
    let roots = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: Some(&raw),
            env_raw: None,
            config_roots: &[],
            launcher_default_raw: None,
            fallback_cwd: tmp.path(),
        },
        &mut |message| warnings.push(message.to_owned()),
    );
    assert_eq!(roots, vec![canon(&real)]);
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("non-absolute")));
    assert!(warnings.iter().any(|w| w.contains("non-existent")));
}

#[test]
fn containment_is_segment_aware_and_fails_closed() {
    let tmp = scratch();
    let work = mkdir(tmp.path(), "work");
    let evil = mkdir(tmp.path(), "work-evil");
    assert!(is_within_root(&work.join("child"), &work));
    assert!(is_within_root(&work, &work));
    assert!(!is_within_root(&evil, &work));
    assert!(!is_within_root(&tmp.path().join("elsewhere"), &work));
}

#[test]
fn sensitive_workspaces_are_refused_even_inside_a_root() {
    let tmp = scratch();
    let root = mkdir(tmp.path(), "root");
    let hidden = mkdir(&root, ".ssh");
    let state = mkdir(tmp.path(), "state");
    let inside_state = mkdir(&state, "keys");
    let normal = mkdir(&root, "project");

    assert!(is_sensitive_workspace(&hidden, Some(&state)));
    assert!(is_sensitive_workspace(&inside_state, Some(&state)));
    assert!(!is_sensitive_workspace(&normal, Some(&state)));

    let roots = vec![canon(&root), canon(&state)];
    assert!(!is_allowed_workspace(&hidden, &roots, Some(&state)));
    assert!(!is_allowed_workspace(&inside_state, &roots, Some(&state)));
    assert!(is_allowed_workspace(&normal, &roots, Some(&state)));
}

#[test]
fn refusal_frame_names_effective_roots_and_the_fix() {
    let tmp = scratch();
    let root = mkdir(tmp.path(), "root");
    let message = outside_roots_frame_message(&[canon(&root)]);
    assert!(
        message.contains(&canon(&root).display().to_string()),
        "{message}"
    );
    assert!(message.contains(ALLOWED_ROOTS_ENV), "{message}");
    assert!(message.contains("web.allowed_roots"), "{message}");
    let empty = outside_roots_frame_message(&[]);
    assert!(empty.contains("(none set)"), "{empty}");
}

#[test]
fn state_root_resolves_only_through_brand_home() {
    let tmp = scratch();
    let relocated = mkdir(tmp.path(), "relocated-state");
    let real_home = mkdir(tmp.path(), "real-home");
    // KERVAN_HOME wins; the helper canonicalizes an existing relocated root.
    let _guard = HomeEnv::new(Some(&real_home), Some(&relocated));
    assert_eq!(kervan_state_root_opt(), Some(canon(&relocated)));
    // The real home's .kervan need not exist: assert on the path, not a
    // canonicalization that would fail on a deliberately absent directory.
    assert_ne!(kervan_state_root_opt(), Some(real_home.join(".kervan")));
}
