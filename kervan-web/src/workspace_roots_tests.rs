//! Hermetic workspace-root tests: injected env values and tempdir paths, no
//! process-wide env mutation and no real `~/.kervan`.

use std::path::{Path, PathBuf};

use super::{
    canonicalize_path, fallback_cwd_unusable, is_allowed_workspace, is_sensitive_workspace,
    is_within_root, outside_roots_frame_message, parse_allowed_roots_flag, resolve_allowed_roots,
    split_csv, ResolveAllowedRootsInput, RootsSource, ALLOWED_ROOTS_ENV, DEFAULT_ROOTS_ENV,
};

fn scratch() -> tempfile::TempDir {
    // tempfile's default `.tmp` prefix would itself look like a private
    // dot-segment; use a plain prefix so only the test's own paths matter.
    tempfile::Builder::new()
        .prefix("kervan-")
        .tempdir()
        .unwrap()
}

fn mkdir(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn canon(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}

#[test]
fn knob_names_and_flag_parsing_match_the_gateway() {
    assert_eq!(ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
    assert_eq!(DEFAULT_ROOTS_ENV, "KERVAN_WEB_DEFAULT_ROOTS");
    let args = vec![
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--allowed-roots".to_string(),
        "/srv/a,/srv/b".to_string(),
    ];
    assert_eq!(
        parse_allowed_roots_flag(&args).as_deref(),
        Some("/srv/a,/srv/b")
    );
    let eq = vec!["--allowed-roots=/srv/c".to_string()];
    assert_eq!(parse_allowed_roots_flag(&eq).as_deref(), Some("/srv/c"));
    let dangling = vec!["--allowed-roots".to_string(), "--host".to_string()];
    assert_eq!(parse_allowed_roots_flag(&dangling), None);
    assert_eq!(split_csv(" /a, , /b "), vec!["/a", "/b"]);
}

#[test]
fn resolution_follows_cli_env_config_default_then_fallback() {
    let dir = scratch();
    let cli = mkdir(dir.path(), "cli");
    let env = mkdir(dir.path(), "env");
    let cfg_dir = mkdir(dir.path(), "cfg");
    let default = mkdir(dir.path(), "default");
    let fallback = mkdir(dir.path(), "fallback");
    let noop = |_: &str| {};
    let resolve =
        |cli_r: Option<&str>, env_r: Option<&str>, cfg_r: &[String], def_r: Option<&str>| {
            resolve_allowed_roots(
                &ResolveAllowedRootsInput {
                    cli_roots: cli_r,
                    env_raw: env_r,
                    config_roots: cfg_r,
                    launcher_default_raw: def_r,
                    fallback_cwd: &fallback,
                    home: None,
                    state_root: None,
                },
                &noop,
            )
            .0
        };

    let cli_s = cli.to_string_lossy().to_string();
    let env_s = env.to_string_lossy().to_string();
    let cfg_s = cfg_dir.to_string_lossy().to_string();
    let def_s = default.to_string_lossy().to_string();
    let cfg = [cfg_s.clone()];

    assert_eq!(
        resolve(Some(&cli_s), Some(&env_s), &cfg, Some(&def_s)),
        vec![canon(&cli)]
    );
    assert_eq!(
        resolve(None, Some(&env_s), &cfg, Some(&def_s)),
        vec![canon(&env)]
    );
    assert_eq!(
        resolve(None, None, &cfg, Some(&def_s)),
        vec![canon(&cfg_dir)]
    );
    assert_eq!(
        resolve(None, None, &[], Some(&def_s)),
        vec![canon(&default)]
    );
    assert_eq!(resolve(None, None, &[], None), vec![canon(&fallback)]);
    // A blank source is not a source; the next tier resolves.
    assert_eq!(
        resolve(Some("   "), None, &cfg, None),
        vec![canon(&cfg_dir)]
    );
}

#[test]
fn blank_config_roots_fall_through_instead_of_tagging_source_config() {
    // M3 (PR #1310 review): config entries that are all blank filter to
    // zero candidates, so the rung must not claim `source=config`; the
    // ladder falls through to the next rung.
    let dir = scratch();
    let default = mkdir(dir.path(), "default");
    let fallback = mkdir(dir.path(), "fallback");
    let blank_cfg = ["".to_string(), "   ".to_string()];
    let def_s = default.to_string_lossy().to_string();
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: None,
            config_roots: &blank_cfg,
            launcher_default_raw: Some(&def_s),
            fallback_cwd: &fallback,
            home: None,
            state_root: None,
        },
        &|_| {},
    );
    assert_eq!(roots, vec![canon(&default)]);
    assert_eq!(source, RootsSource::LauncherDefault);

    // With no later rung either, the guarded cwd fallback answers — still
    // not `config`.
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: None,
            config_roots: &blank_cfg,
            launcher_default_raw: None,
            fallback_cwd: &fallback,
            home: None,
            state_root: None,
        },
        &|_| {},
    );
    assert_eq!(roots, vec![canon(&fallback)]);
    assert_eq!(source, RootsSource::Cwd);
}

#[test]
fn unusable_entries_are_dropped_and_nonexistent_paths_fail_closed() {
    let dir = scratch();
    let real = mkdir(dir.path(), "real");
    let warnings = std::cell::RefCell::new(Vec::new());
    let warn = |m: &str| warnings.borrow_mut().push(m.to_owned());
    let raw = format!(
        "{}, relative/path, {},",
        real.display(),
        dir.path().join("missing").display()
    );
    let (roots, _) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: Some(&raw),
            env_raw: None,
            config_roots: &[],
            launcher_default_raw: None,
            fallback_cwd: dir.path(),
            home: None,
            state_root: None,
        },
        &warn,
    );
    assert_eq!(roots, vec![canon(&real)]);
    assert_eq!(
        warnings.borrow().len(),
        2,
        "non-absolute and non-existent entries are reported"
    );
    assert!(canonicalize_path(&dir.path().join("missing")).is_none());
}

#[test]
fn containment_is_segment_aware_and_platform_case_sensitive() {
    let root = PathBuf::from("/srv/work");
    let child = PathBuf::from("/srv/work/project");
    let evil = PathBuf::from("/srv/work-evil");
    assert!(is_within_root(&child, &root, false));
    assert!(is_within_root(&root, &root, false));
    assert!(!is_within_root(&evil, &root, false));
    assert!(!is_within_root(&PathBuf::from("/elsewhere"), &root, false));

    let win_project = PathBuf::from(r"C:\Users\Ozgur\Projects\kervan");
    let win_root = PathBuf::from("c:/users/ozgur");
    assert!(is_within_root(&win_project, &win_root, true));
    assert!(!is_within_root(&win_project, &win_root, false));
    // The verbatim prefix `fs::canonicalize` adds on Windows must not break
    // containment (same vector as web_roots.rs).
    let verbatim = PathBuf::from(r"\\?\C:\Users\ozgur\Projects\kervan");
    assert!(is_within_root(&verbatim, &win_root, true));
    assert!(is_within_root(
        &PathBuf::from("/anything"),
        Path::new("/"),
        false
    ));
}

#[test]
fn sensitive_and_allowed_workspace_fail_closed() {
    let dir = scratch();
    let state = mkdir(dir.path(), "state");
    let inside_state = mkdir(&state, "project");
    let dotted = mkdir(dir.path(), ".ssh");
    let work = mkdir(dir.path(), "work");
    let project = mkdir(&work, "project");
    let roots = vec![canon(dir.path())];

    assert!(is_sensitive_workspace(
        &canon(&inside_state),
        Some(&canon(&state))
    ));
    assert!(is_sensitive_workspace(&canon(&dotted), None));
    assert!(!is_sensitive_workspace(
        &canon(&project),
        Some(&canon(&state))
    ));

    assert!(!is_allowed_workspace(
        &canon(&inside_state),
        &roots,
        Some(&canon(&state))
    ));
    assert!(!is_allowed_workspace(&canon(&dotted), &roots, None));
    assert!(is_allowed_workspace(
        &canon(&project),
        &roots,
        Some(&canon(&state))
    ));
    assert!(!is_allowed_workspace(&canon(&project), &[], None));
}

#[test]
fn refusal_frame_names_effective_roots_never_the_client_cwd() {
    let roots = vec![PathBuf::from("/srv/a"), PathBuf::from("/srv/b")];
    let message = outside_roots_frame_message(&roots);
    assert!(message.contains("/srv/a, /srv/b"));
    assert!(message.contains(ALLOWED_ROOTS_ENV));
    assert!(message.contains("web.allowed_roots"));
    assert!(outside_roots_frame_message(&[]).contains("(none set)"));
}

#[test]
fn cwd_inside_state_root_is_replaced_by_home_with_source_tag() {
    let dir = scratch();
    let state = mkdir(dir.path(), "state");
    let cwd_inside = mkdir(&state, "launch");
    let home = mkdir(dir.path(), "home");
    let warnings = std::cell::RefCell::new(Vec::new());
    let warn = |m: &str| warnings.borrow_mut().push(m.to_owned());
    assert!(fallback_cwd_unusable(&cwd_inside, Some(&canon(&state))));
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: None,
            config_roots: &[],
            launcher_default_raw: None,
            fallback_cwd: &cwd_inside,
            home: Some(home.clone()),
            state_root: Some(canon(&state)),
        },
        &warn,
    );
    assert_eq!(roots, vec![canon(&home)]);
    assert_eq!(source, RootsSource::HomeSubstituted);
    assert_eq!(source.as_str(), "home-substituted");
    assert!(
        warnings.borrow().iter().any(|m| m.contains("substituting")),
        "{:?}",
        warnings.borrow()
    );
}

#[test]
fn normal_cwd_stays_cwd_and_launcher_default_still_wins() {
    let dir = scratch();
    let cwd = mkdir(dir.path(), "work");
    let state = mkdir(dir.path(), "state");
    let home = mkdir(dir.path(), "home");
    let default = mkdir(dir.path(), "default");
    let noop = |_: &str| {};
    assert!(!fallback_cwd_unusable(&cwd, Some(&canon(&state))));
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: None,
            config_roots: &[],
            launcher_default_raw: None,
            fallback_cwd: &cwd,
            home: Some(home.clone()),
            state_root: Some(canon(&state)),
        },
        &noop,
    );
    assert_eq!(roots, vec![canon(&cwd)]);
    assert_eq!(source.as_str(), "cwd");

    // The launcher-default rung wins over the guarded cwd fallback (#1298):
    // even an inside-state cwd is not consulted when the rung resolves.
    let inside = mkdir(&state, "launch");
    let def_s = default.to_string_lossy().to_string();
    let input = ResolveAllowedRootsInput {
        cli_roots: None,
        env_raw: None,
        config_roots: &[],
        launcher_default_raw: Some(&def_s),
        fallback_cwd: &inside,
        home: Some(home.clone()),
        state_root: Some(canon(&state)),
    };
    let (roots, source) = resolve_allowed_roots(&input, &noop);
    assert_eq!(roots, vec![canon(&default)]);
    assert_eq!(source.as_str(), "launcher-default");
}

#[test]
fn blank_env_roots_warn_and_fall_through() {
    let dir = scratch();
    let default = mkdir(dir.path(), "default");
    let fallback = mkdir(dir.path(), "fallback");
    let def_s = default.to_string_lossy().to_string();

    let warnings = std::cell::RefCell::new(Vec::new());
    let warn = |m: &str| warnings.borrow_mut().push(m.to_owned());
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: Some("   "),
            config_roots: &[],
            launcher_default_raw: Some(&def_s),
            fallback_cwd: &fallback,
            home: None,
            state_root: None,
        },
        &warn,
    );
    assert_eq!(roots, vec![canon(&default)]);
    assert_eq!(source, RootsSource::LauncherDefault);
    assert_eq!(warnings.borrow().len(), 1);
    assert!(
        warnings.borrow()[0].contains(ALLOWED_ROOTS_ENV),
        "{:?}",
        warnings.borrow()
    );

    warnings.borrow_mut().clear();
    let (roots, source) = resolve_allowed_roots(
        &ResolveAllowedRootsInput {
            cli_roots: None,
            env_raw: None,
            config_roots: &[],
            launcher_default_raw: Some("  \t "),
            fallback_cwd: &fallback,
            home: None,
            state_root: None,
        },
        &warn,
    );
    assert_eq!(roots, vec![canon(&fallback)]);
    assert_eq!(source, RootsSource::Cwd);
    assert_eq!(warnings.borrow().len(), 1);
    assert!(
        warnings.borrow()[0].contains(DEFAULT_ROOTS_ENV),
        "{:?}",
        warnings.borrow()
    );
    assert!(
        warnings.borrow()[0].contains("guarded cwd/home fallback"),
        "{:?}",
        warnings.borrow()
    );
}
