//! Unit tests for `path_deny`, moved out to keep the production module
//! inside the length budget. Hermetic: symlink fixtures live in tempdirs.

use super::*;

fn denied(tool: &str, input: serde_json::Value) -> Option<String> {
    denied_write_target(tool, Some(&input.to_string()))
}

#[test]
fn denies_env_git_and_ssh_writes() {
    for path in [
        ".env",
        "config.env",
        ".env.local",
        "./.env",
        "app/../.env",
        ".git/config",
        ".git/hooks/pre-commit",
        "/repo/.git",
        "~/.ssh/authorized_keys",
        "/home/someone/.ssh/id_ed25519",
        ".ssh/config",
    ] {
        assert!(
            denied(
                "FileWrite",
                serde_json::json!({ "file_path": path, "content": "x" })
            )
            .is_some(),
            "FileWrite to {path} must be denied"
        );
    }
}

#[test]
fn covers_edit_and_notebook_paths() {
    assert!(denied("FileEdit", serde_json::json!({ "file_path": ".env" })).is_some());
    assert!(denied(
        "NotebookEditTool",
        serde_json::json!({ "notebook_path": ".git/config" })
    )
    .is_some());
    assert!(denied("Write", serde_json::json!({ "file_path": ".env" })).is_some());
}

#[test]
fn leaves_ordinary_and_read_only_targets_alone() {
    for path in [
        "src/main.rs",
        ".gitignore",
        "docs/.github/workflows/ci.yml",
        ".env.example",
        ".env.sample",
        "env.rs",
    ] {
        assert!(
            denied("FileWrite", serde_json::json!({ "file_path": path })).is_none(),
            "FileWrite to {path} must not be denied"
        );
    }
    // A read tool of the same name shape is never affected: FileRead has
    // no write target field at all.
    assert!(denied("FileRead", serde_json::json!({ "file_path": ".env" })).is_none());
    assert!(denied("Bash", serde_json::json!({ "command": "echo x > .env" })).is_none());
}

#[test]
fn missing_input_or_path_is_inert() {
    assert!(denied_write_target("FileWrite", None).is_none());
    assert!(denied("FileWrite", serde_json::json!({ "content": "x" })).is_none());
    assert!(denied("FileWrite", serde_json::json!({ "file_path": 7 })).is_none());
    assert!(denied_write_target("FileWrite", Some("not json")).is_none());
}

#[test]
fn state_root_files_are_protected_only_at_the_root() {
    let root = std::path::Path::new("/home/op/.kervan");
    for path in [
        "/home/op/.kervan/AGENTS.md",
        "/home/op/.kervan/config.json",
        "/home/op/.kervan/sub/../AGENTS.md",
        "./home/op/.kervan/AGENTS.md",
    ] {
        assert!(
            is_protected_state_root_file(path, root),
            "{path} must be protected"
        );
    }
    for path in [
        "/home/op/project/AGENTS.md",
        "/home/op/project/config.json",
        "/home/op/.kervan/sessions/note.md",
        "/home/op/.kervan/nested/AGENTS.md",
        "/home/op/.kervan/../AGENTS.md",
        "/home/op/.kervan/AGENTS.md.bak",
        "AGENTS.md",
    ] {
        assert!(
            !is_protected_state_root_file(path, root),
            "{path} must not be protected"
        );
    }
    // Relative root spelling denies the matching relative target.
    let rel_root = std::path::Path::new(".kervan");
    assert!(is_protected_state_root_file(
        ".kervan/config.json",
        rel_root
    ));
}

#[test]
fn dot_segments_cannot_hide_or_invent_a_protected_path() {
    // `.env` cancelled by `..` is a different path, and must not deny.
    assert!(denied(
        "FileWrite",
        serde_json::json!({ "file_path": ".env/../notes.md" })
    )
    .is_none());
    // `.git` cancelled by `..` likewise.
    assert!(denied(
        "FileWrite",
        serde_json::json!({ "file_path": ".git/../README.md" })
    )
    .is_none());
    // ... but `..` in front of the protected component still denies.
    assert!(denied(
        "FileWrite",
        serde_json::json!({ "file_path": "a/b/../../.env" })
    )
    .is_some());
}

/// #1181: credential variants the lexical deny used to miss — `.envrc`,
/// backup suffixes on credential files (`prod.env.bak`), and
/// Windows-style trailing dot/space on the protected component.
#[test]
fn denies_credential_variants_backups_and_trailing_separators() {
    for path in [
        ".envrc",
        "prod.envrc",
        ".envrc.bak",
        "prod.env.bak",
        ".env.local.bak",
        ".env.bak",
        "prod.env.local",
        ".env~",
        ".env.local~",
        ".env.save",
        ".env.old",
        ".env.orig",
        ".env.backup",
        ".env.",
        ".env ",
        ".env.local.",
        ".env.local ",
        ".git./config",
        ".ssh /id_rsa",
        "config.env.bak",
    ] {
        assert!(
            denied("FileWrite", serde_json::json!({ "file_path": path })).is_some(),
            "FileWrite to {path} must be denied"
        );
    }
    // Templates (and their backups) and ordinary backups stay writable.
    for path in [
        ".env.example",
        ".env.example.bak",
        ".env.example.",
        ".env.sample~",
        "notes.md.bak",
        "env.example",
    ] {
        assert!(
            denied("FileWrite", serde_json::json!({ "file_path": path })).is_none(),
            "FileWrite to {path} must not be denied"
        );
    }
}

/// #1181: a symlink inside an ordinary (granted-looking) prefix that
/// resolves into a protected location is denied on its canonical
/// target, including a not-yet-created tail behind the link.
#[cfg(unix)]
#[test]
fn symlink_into_protected_location_is_denied_on_canonical_target() {
    let tmp = tempfile::tempdir().unwrap();
    let protected = tmp.path().join("protected");
    std::fs::create_dir_all(protected.join(".ssh")).unwrap();
    std::fs::write(protected.join(".ssh/id_rsa"), "key").unwrap();
    std::fs::write(protected.join("prod.env"), "SECRET=1").unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::os::unix::fs::symlink(protected.join(".ssh"), workspace.join("keys")).unwrap();
    std::os::unix::fs::symlink(&protected, workspace.join("vault")).unwrap();

    for target in [
        workspace.join("keys/id_rsa"),
        workspace.join("keys/new_key"),
        workspace.join("vault/prod.env"),
        workspace.join("vault/prod.env.bak"),
    ] {
        let path = target.to_string_lossy();
        assert!(
            denied(
                "FileWrite",
                serde_json::json!({ "file_path": path.as_ref() })
            )
            .is_some(),
            "symlinked write to {path} must be denied"
        );
    }
    // An ordinary file through the same workspace is untouched.
    assert!(denied(
        "FileWrite",
        serde_json::json!({ "file_path": workspace.join("notes.md").to_string_lossy().as_ref() })
    )
    .is_none());
}

/// #1181: a symlink pointing at the state root makes
/// `<link>/config.json` the protected state-root file on its canonical
/// target, even though the lexical spelling sits outside the root.
#[cfg(unix)]
#[test]
fn symlink_into_state_root_is_protected_on_canonical_target() {
    let tmp = tempfile::tempdir().unwrap();
    let state_root = tmp.path().join("state");
    std::fs::create_dir_all(&state_root).unwrap();
    std::fs::write(state_root.join("config.json"), "{}").unwrap();
    std::fs::write(state_root.join("AGENTS.md"), "rules").unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::os::unix::fs::symlink(&state_root, workspace.join("home")).unwrap();

    for name in ["config.json", "AGENTS.md"] {
        let target = workspace.join("home").join(name);
        assert!(
            is_protected_state_root_file(&target.to_string_lossy(), &state_root),
            "{} via symlink must be protected",
            target.display()
        );
    }
    // A non-protected state-root file through the same link stays open.
    let note = workspace.join("home/sessions/note.md");
    assert!(!is_protected_state_root_file(
        &note.to_string_lossy(),
        &state_root
    ));
}
