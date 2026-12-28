use super::super::{ProjectEntry, ProjectRegistry};
use super::normalize_lexical;
use std::path::Path;

fn legacy_entry(cwd: &str, id: &str) -> ProjectEntry {
    ProjectEntry {
        id: id.to_string(),
        cwd: cwd.to_string(),
        description: "Legacy".to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
        last_accessed: None,
    }
}

#[test]
fn normalize_lexical_collapses_dot_and_parent_components() {
    assert_eq!(
        normalize_lexical(Path::new("/a/b/./c/../d/")),
        Path::new("/a/b/d")
    );
    assert_eq!(normalize_lexical(Path::new("/a/../b")), Path::new("/b"));
}

#[tokio::test]
async fn register_canonical_dedupes_legacy_spelling_of_missing_dir() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let real = temp.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let canonical = std::fs::canonicalize(&real).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    // A stale/legacy row whose spelling resolves lexically to the same
    // path even though the row itself was persisted with `./`.
    let legacy = format!("{}/./", canonical.display());
    std::fs::write(
        &file,
        serde_json::to_string_pretty(&[legacy_entry(&legacy, "abcd1234")]).unwrap(),
    )
    .unwrap();

    let reg = ProjectRegistry::new_with_path(file);
    let err = reg
        .register_canonical(canonical_str.clone(), "New".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("Project already exists"), "{err}");
    assert!(err.contains("abcd1234"), "{err}");
    assert_eq!(reg.list().await.len(), 1);
}

#[tokio::test]
async fn register_canonical_dedupes_legacy_spelling_via_lexical_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let real = temp.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let canonical = std::fs::canonicalize(&real).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    std::fs::remove_dir_all(&real).unwrap();
    // The legacy row lexically names the same directory but no longer exists
    // on disk, so only the lexical normalization fallback can catch it.
    let legacy = format!("{}/child/../", canonical.display());
    assert!(tokio::fs::canonicalize(&legacy).await.is_err());
    std::fs::write(
        &file,
        serde_json::to_string_pretty(&[legacy_entry(&legacy, "face1234")]).unwrap(),
    )
    .unwrap();

    let reg = ProjectRegistry::new_with_path(file);
    let err = reg
        .register_canonical(canonical_str, "New".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("Project already exists"), "{err}");
    assert!(err.contains("face1234"), "{err}");
    assert_eq!(reg.list().await.len(), 1);
}

#[tokio::test]
async fn register_canonical_dedupes_existing_symlink_spelling() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let real = temp.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let canonical = std::fs::canonicalize(&real).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    // Legacy row stored under a symlinked spelling of the same directory.
    #[cfg(unix)]
    let legacy = {
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        link.to_string_lossy().into_owned()
    };
    #[cfg(not(unix))]
    let legacy = canonical_str.clone();
    std::fs::write(
        &file,
        serde_json::to_string_pretty(&[legacy_entry(&legacy, "deadbeef")]).unwrap(),
    )
    .unwrap();

    let reg = ProjectRegistry::new_with_path(file);
    let err = reg
        .register_canonical(canonical_str, "New".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("Project already exists"), "{err}");
    assert_eq!(reg.list().await.len(), 1);
}

#[tokio::test]
async fn register_preserves_exact_spelling_semantics() {
    let temp = tempfile::tempdir().unwrap();
    let reg = ProjectRegistry::new_with_path(temp.path().join("projects.json"));
    let a = reg
        .register("/workspace/a".into(), "A".into())
        .await
        .unwrap();
    let b = reg
        .register("/workspace/a/".into(), "A slash".into())
        .await
        .unwrap();
    assert_ne!(a.id, b.id, "8-char ids must stay unique");
    assert_eq!(reg.list().await.len(), 2);
}
