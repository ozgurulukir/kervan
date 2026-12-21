use super::*;
use crate::test_support::HomeEnv;
use std::fs;
use tempfile::TempDir;

fn root_with_artifacts() -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("events")).unwrap();
    fs::write(dir.path().join("events/live.jsonl"), "[]\n").unwrap();
    fs::write(dir.path().join("events/live.1.jsonl"), "[]\n").unwrap();
    fs::write(dir.path().join("config.json"), "secret").unwrap();
    dir
}

#[test]
fn allowlist_is_deny_by_default() {
    let dir = root_with_artifacts();
    let root = dir.path();
    for allowed in ["events/live.jsonl", "events/live.1.jsonl"] {
        assert!(is_data_path_allowed(root, &root.join(allowed)));
    }
    for denied in [
        "config.json",
        "events/live.jsonl.bak",
        "events",
        "memory.jsonl",
        "events/live.jsonl/x",
    ] {
        assert!(!is_data_path_allowed(root, &root.join(denied)), "{denied}");
    }
    assert!(!is_data_path_allowed(root, root));
    assert!(!is_data_path_allowed(root, &PathBuf::from("/etc/passwd")));
    // The injected-allowlist seam only admits what the caller enumerates.
    assert!(is_data_path_allowed_in(
        root,
        &root.join("custom"),
        &["custom"]
    ));
    assert!(!is_data_path_allowed_in(
        root,
        &root.join("other"),
        &["custom"]
    ));
}

#[test]
fn safe_data_path_contains_and_returns_the_lexical_path() {
    let dir = root_with_artifacts();
    let root = dir.path();
    let target = root.join("events/live.jsonl");
    assert_eq!(
        safe_data_path(root, target.to_str().unwrap(), None),
        Some(target.clone())
    );
    assert_eq!(safe_data_path(root, "", None), None);
    assert_eq!(safe_data_path(root, "/etc/passwd", None), None);
    // A `..` that escapes the root is refused even before the file exists.
    let escape = format!("{}/events/../../outside", root.display());
    assert_eq!(safe_data_path(root, &escape, None), None);
}

#[cfg(unix)]
#[test]
fn safe_data_path_refuses_posix_symlinks() {
    use std::os::unix::fs::symlink;
    let dir = root_with_artifacts();
    let outside = TempDir::new().unwrap();
    let target = outside.path().join("secret.jsonl");
    fs::write(&target, "[]").unwrap();

    let planted = dir.path().join("events/planted.jsonl");
    symlink(&target, &planted).unwrap();
    assert_eq!(
        safe_data_path(dir.path(), planted.to_str().unwrap(), None),
        None,
        "a symlink under the root must be refused"
    );

    let dangling = dir.path().join("events/dangling.jsonl");
    symlink(outside.path().join("missing.jsonl"), &dangling).unwrap();
    assert_eq!(
        safe_data_path(dir.path(), dangling.to_str().unwrap(), None),
        None
    );
}

#[test]
fn tilde_expansion_uses_the_injected_home() {
    let dir = root_with_artifacts();
    let home = dir.path();
    assert_eq!(
        safe_data_path(home, "~/events/live.jsonl", Some(home)),
        Some(home.join("events/live.jsonl"))
    );
    assert_eq!(safe_data_path(home, "~someone/events", Some(home)), None);
    assert_eq!(safe_data_path(home, "~", None), None);
}

#[test]
fn resolve_data_root_uses_only_brand_home() {
    let dir = root_with_artifacts();
    let _env = HomeEnv::new(Some(dir.path()), Some(dir.path()));
    assert_eq!(resolve_data_root(), Some(dir.path().to_path_buf()));
    drop(_env);

    let _env = HomeEnv::new(None, None);
    assert_eq!(resolve_data_root(), None);
}
