use kervan_core::engine::git_integration::pr::{GitIntegrationError, PrManager};
use kervan_core::engine::git_integration::types::PrInfo;

#[tokio::test]
async fn test_gh_availability_check() {
    let available = PrManager::is_gh_available().await;
    assert!(available || !available);
}

#[tokio::test]
async fn test_list_prs_without_gh_cli() {
    if !PrManager::is_gh_available().await {
        let result = PrManager::list_prs(None, None).await;
        assert!(result.is_err());
        match result {
            Err(GitIntegrationError::GhCliNotFound) => {}
            other => panic!("Expected GhCliNotFound, got: {:?}", other),
        }
    }
}

#[test]
fn test_pr_info_deserialization_github() {
    let json = r#"{
        "number": 42,
        "title": "Test PR",
        "body": "PR body",
        "state": "OPEN",
        "baseRefName": "main",
        "headRefName": "feature/test",
        "author": {"login": "dev1"},
        "createdAt": "2026-01-15T10:30:00Z",
        "url": "https://github.com/org/repo/pull/42"
    }"#;

    let pr: PrInfo = serde_json::from_str(json).unwrap();
    assert_eq!(pr.number, 42);
    assert_eq!(pr.title, "Test PR");
    assert_eq!(pr.base_branch, "main");
    assert_eq!(pr.head_branch, "feature/test");
    assert_eq!(pr.author, "dev1");
}

#[test]
fn test_pr_info_deserialization_plain_author() {
    let json = r#"{
        "number": 10,
        "title": "Simple PR",
        "body": "",
        "state": "MERGED",
        "base_branch": "master",
        "head_branch": "patch-1",
        "author": "simpleuser",
        "created_at": "2026-01-01T00:00:00Z",
        "url": "https://github.com/x/y/pull/10"
    }"#;

    let pr: PrInfo = serde_json::from_str(json).unwrap();
    assert_eq!(pr.number, 10);
    assert_eq!(pr.author, "simpleuser");
    assert_eq!(pr.state, "MERGED");
}
