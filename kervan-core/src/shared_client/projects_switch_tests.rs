//! #1193: registry lookups must precede the writer lock, and every failed
//! project lookup uses one error code.

use super::JSONRPC_PROJECT_ERROR;
use kervan_core::engine::projects::ProjectRegistry;
use tempfile::tempdir;

/// The switch surface resolves through the one shared `find_project` resolver
/// (index, cwd hash, prefix, ambiguity) rather than a local copy.
#[tokio::test]
async fn switch_resolver_handles_prefix_index_cwd_hash_and_unknown() {
    let dir = tempdir().unwrap();
    let registry = ProjectRegistry::new_with_path(dir.path().join("projects.json"));
    let project = registry
        .register(
            dir.path().to_string_lossy().to_string(),
            "test workspace".into(),
        )
        .await
        .unwrap();

    assert_eq!(
        registry.find_project(&project.id[..4]).await.unwrap().cwd,
        project.cwd
    );
    assert_eq!(registry.find_project("1").await.unwrap().cwd, project.cwd);
    assert_eq!(
        registry.find_project(&project.cwd).await.unwrap().id,
        project.id
    );
    let hash = kervan_core::engine::transcript::cwd_identity_hash(&project.cwd);
    assert_eq!(
        registry.find_project(&hash[..6]).await.unwrap().id,
        project.id
    );
    assert_eq!(
        registry
            .find_project(&format!("{hash}-main"))
            .await
            .unwrap()
            .id,
        project.id
    );
    assert!(registry.find_project("no-such-project").await.is_err());
    // An all-digit query can still be the hash prefix of a generated id
    // ("99" matched when that id happened to start with 99). Use a non-hex
    // key so the unknown case is deterministic on every host.
    assert!(registry.find_project("zzzz-not-a-project").await.is_err());
}

#[test]
fn registry_work_precedes_the_writer_lock() {
    let src = include_str!("projects_switch.rs");
    let body_start = src
        .find("pub(crate) async fn scm_projects_switch")
        .expect("switch handler");
    let body = &src[body_start..];
    // The `~` home branch has its own early writer lock; measure the registry
    // path from the comment that declares the compute-then-lock contract.
    let main = body
        .find("#1193: registry work happens with NO writer guard held")
        .expect("compute-then-lock marker");
    let main = &body[main..];
    let resolve = main
        .find("shared.project_registry.find_project(")
        .expect("handler resolves through the shared registry resolver");
    let first_lock = main
        .find("writer.lock().await")
        .expect("handler writes replies");
    assert!(
        resolve < first_lock,
        "registry lookup moved back under the writer guard"
    );
    let before: String = main[..resolve]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    assert!(
        !before.contains("find_project") && !before.contains(".list()"),
        "registry lookup happened before the helper"
    );
}

#[test]
fn failed_lookup_uses_project_error_code() {
    let src = include_str!("projects_switch.rs");
    let body_start = src.find("pub(crate) async fn scm_projects_switch").unwrap();
    let body = &src[body_start..];
    let lookup = body.find("projects switch lookup").expect("lookup arm");
    let err_arm = &body[lookup..];
    let compact: String = err_arm.split_whitespace().collect();
    assert!(
        compact.contains("send_error(Some(id),JSONRPC_PROJECT_ERROR,error)"),
        "project-not-found must use JSONRPC_PROJECT_ERROR ({JSONRPC_PROJECT_ERROR})"
    );
    // A missing directory is not "project not found": it is an application
    // error and keeps the existing -32000 contract; assert the two codes are
    // still distinguished in the handler.
    assert!(body.contains("JSONRPC_APP_ERROR"));
}
