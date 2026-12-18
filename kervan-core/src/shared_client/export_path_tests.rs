use super::export_path::contain_export_path;
#[cfg(unix)]
use std::path::Path;

#[tokio::test]
async fn export_path_contains_cwd_and_rejects_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = std::fs::canonicalize(dir.path()).unwrap();
    let ok = contain_export_path("training.jsonl", &cwd).await.unwrap();
    assert_eq!(ok, cwd.join("training.jsonl"));
    assert!(contain_export_path("../escape.jsonl", &cwd).await.is_err());
    assert!(contain_export_path("/etc/passwd", &cwd).await.is_err());
    assert!(contain_export_path("", &cwd).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn export_path_rejects_symlink_escape() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = std::fs::canonicalize(dir.path()).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), cwd.join("link")).unwrap();
    assert!(contain_export_path("link/export.jsonl", Path::new(&cwd))
        .await
        .is_err());
}
/// The containment helper is only useful if both handlers actually call it.
#[test]
fn export_path_is_wired_into_both_handlers() {
    let system = include_str!("system.rs");
    let dispatch = include_str!("dispatch_admin.rs");
    assert!(system.contains("contain_export_path("));
    assert!(dispatch.contains("scm_evolution_export(shared, work_cwd, writer, id, path).await;"));
}
