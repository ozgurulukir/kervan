use super::*;
use crate::tools::trait_def::ToolContext;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::watch;

fn ctx(cwd: &std::path::Path) -> ToolContext {
    let (_tx, rx) = watch::channel(false);
    ToolContext {
        cwd: cwd.to_path_buf(),
        model: "test".into(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 100_000,
        auto_compact_threshold_ratio: 0.8,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

#[test]
fn task_cwd_defaults_to_canonical_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let resolved = resolve_task_cwd(&json!({ "operation": "start" }), &ctx(dir.path())).unwrap();
    assert_eq!(resolved, canonicalize_existing_prefix(dir.path()));
}

#[test]
fn task_cwd_accepts_relative_subdirectory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("build")).unwrap();
    for key in ["cwd", "path", "project"] {
        let resolved = resolve_task_cwd(&json!({ key: "./build" }), &ctx(dir.path())).unwrap();
        assert_eq!(
            resolved,
            canonicalize_existing_prefix(&dir.path().join("build"))
        );
    }
}

#[test]
fn task_cwd_refuses_parent_traversal_and_absolute_outside_paths() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    for input in [
        json!({ "cwd": "../outside" }),
        json!({ "path": "sub/../../../outside" }),
        json!({ "project": outside.to_string_lossy() }),
    ] {
        let err = resolve_task_cwd(&input, &ctx(&dir.path().join("sub"))).unwrap_err();
        assert!(err.contains("outside the allowed workspace"), "{err}");
    }
}

#[cfg(unix)]
#[test]
fn task_cwd_refuses_symlink_escape() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), dir.path().join("escape")).unwrap();
    let err = resolve_task_cwd(&json!({ "cwd": "escape" }), &ctx(dir.path())).unwrap_err();
    assert!(err.contains("outside the allowed workspace"), "{err}");
}
