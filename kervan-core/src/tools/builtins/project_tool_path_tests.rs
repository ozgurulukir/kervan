use super::project_tool_path::canonicalize_register_path;
use crate::brand_home::test_env::HomeEnv;
use std::path::Path;

#[tokio::test]
async fn expands_tilde_and_requires_existing_directory() {
    let temp = tempfile::tempdir().unwrap();
    let _home = HomeEnv::new(Some(temp.path()), None);
    let home_project = temp.path().join("service");
    std::fs::create_dir_all(&home_project).unwrap();
    let expected = std::fs::canonicalize(&home_project).unwrap();

    assert_eq!(
        canonicalize_register_path("~/service", Path::new("/unrelated"))
            .await
            .unwrap(),
        expected
    );
    assert_eq!(
        canonicalize_register_path("~", Path::new("/unrelated"))
            .await
            .unwrap(),
        std::fs::canonicalize(temp.path()).unwrap()
    );
}

#[tokio::test]
async fn rejects_tilde_when_home_is_unavailable() {
    let _home = HomeEnv::new(None, None);
    let err = canonicalize_register_path("~/service", Path::new("/work"))
        .await
        .unwrap_err();
    assert!(err.contains("home directory is unavailable"), "{err}");
}

#[tokio::test]
async fn resolves_relative_paths_against_session_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let session = temp.path().join("session");
    let nested = session.join("apps/backend");
    std::fs::create_dir_all(&nested).unwrap();

    let resolved = canonicalize_register_path("apps/backend", &session)
        .await
        .unwrap();
    assert_eq!(resolved, std::fs::canonicalize(&nested).unwrap());
    assert!(
        !resolved.as_os_str().to_string_lossy().starts_with(r"\\?\"),
        "stored cwd must use operator spelling, not Windows verbatim prefix"
    );

    let dot_resolved = canonicalize_register_path("./apps/../apps/backend/", &session)
        .await
        .unwrap();
    assert_eq!(dot_resolved, resolved);
}

#[tokio::test]
async fn rejects_nonexistent_and_non_directory_paths() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("nope");
    let err = canonicalize_register_path(missing.to_str().unwrap(), temp.path())
        .await
        .unwrap_err();
    assert!(err.contains("directory does not exist"), "{err}");

    let file = temp.path().join("a-file.txt");
    std::fs::write(&file, "data").unwrap();
    let err = canonicalize_register_path(file.to_str().unwrap(), temp.path())
        .await
        .unwrap_err();
    assert!(err.contains("is not a directory"), "{err}");
}

#[cfg(unix)]
#[tokio::test]
async fn resolves_symlink_to_canonical_directory() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    let link = temp.path().join("link");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();

    assert_eq!(
        canonicalize_register_path(link.to_str().unwrap(), temp.path())
            .await
            .unwrap(),
        std::fs::canonicalize(&real).unwrap()
    );
}
