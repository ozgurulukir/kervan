use super::*;
use std::path::Path;

#[test]
fn home_opt_from_seeds_nothing_when_no_home_is_resolvable() {
    // Empty environment (systemd, `env -i`) must resolve to None so callers
    // seed no writable root instead of falling back to /tmp or ./.kervan.
    assert_eq!(home_opt_from(None, None, None), None);
    assert_eq!(home_opt_from(Some("   ".into()), None, None), None);
}

#[test]
fn home_opt_prefers_the_kervan_home_override() {
    let _env = test_env::HomeEnv::new(
        Some(Path::new("/home/operator")),
        Some(Path::new("/srv/kervan-state")),
    );
    assert_eq!(home_opt(), Some(PathBuf::from("/srv/kervan-state")));
    // The override relocates the *state root*, never the user's home.
    assert_eq!(user_home_opt(), Some(PathBuf::from("/home/operator")));
}

#[test]
fn blank_kervan_home_falls_through_to_the_user_home() {
    let _env = test_env::HomeEnv::new(Some(Path::new("/home/operator")), Some(Path::new("   ")));
    assert_eq!(
        home_opt(),
        Some(PathBuf::from("/home/operator").join(HOME_DIR_NAME))
    );
}

#[test]
fn blank_and_whitespace_home_values_read_as_unset() {
    // `HOME=""` (systemd `Environment=HOME=`, some CI images) used to
    // resolve the *relative* root `.kervan`; it must read as unset instead,
    // the same rule `KERVAN_HOME` already follows (#669).
    {
        let _env = test_env::HomeEnv::new(Some(Path::new("")), None);
        assert_eq!(home_opt(), None);
        assert_eq!(user_home_opt(), None);
        assert_eq!(state_path("config.json"), PathBuf::new());
        assert_eq!(state_dir("sessions"), None);
    }
    {
        let _env = test_env::HomeEnv::new(Some(Path::new("   ")), None);
        assert_eq!(home_opt(), None);
        assert_eq!(user_home_opt(), None);
    }
}

#[test]
fn state_dir_is_the_directory_shape_of_the_same_rule() {
    let _env = test_env::HomeEnv::new(None, Some(Path::new("/srv/kervan-state")));
    assert_eq!(
        state_dir("sessions"),
        Some(PathBuf::from("/srv/kervan-state").join("sessions"))
    );
    assert_eq!(home_opt(), Some(PathBuf::from("/srv/kervan-state")));
}

#[test]
fn state_path_hangs_off_the_resolved_root() {
    let _env = test_env::HomeEnv::new(None, Some(Path::new("/srv/kervan-state")));
    assert_eq!(
        state_path("memory.jsonl"),
        PathBuf::from("/srv/kervan-state").join("memory.jsonl")
    );
}

#[test]
fn empty_environment_resolves_no_root_and_the_empty_sentinel() {
    let _env = test_env::HomeEnv::new(None, None);
    assert_eq!(home_opt(), None);
    assert_eq!(user_home_opt(), None);
    // Nothing is read and nothing is written: never `/tmp/.kervan`, never
    // a cwd-relative `./.kervan` (#669).
    assert_eq!(state_path("sessions"), PathBuf::new());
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
