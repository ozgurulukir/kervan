use chrono::{Duration, Utc};
use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::freshness::{matches_scope, FreshnessEngine};
use kervan_core::engine::catalog::policy::{FreshnessPolicy, FreshnessStatus, StalenessReason};
use std::path::PathBuf;

#[test]
fn test_matches_scope() {
    let scopes = vec![
        "src/**".to_string(),
        "Cargo.lock".to_string(),
        "package.json".to_string(),
    ];

    assert!(matches_scope("src/main.rs", &scopes));
    assert!(matches_scope("src/engine/catalog/mod.rs", &scopes));
    assert!(matches_scope("Cargo.lock", &scopes));
    assert!(matches_scope("package.json", &scopes));
    assert!(!matches_scope("README.md", &scopes));
    assert!(!matches_scope("docs/internals/README.md", &scopes));
}

#[tokio::test]
async fn test_check_freshness_missing_file() {
    let temp = tempfile::tempdir().unwrap();
    let engine = FreshnessEngine::new();

    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:1".to_string(),
        category: IndexCategory::Artifact,
        name: "Test Doc".to_string(),
        relative_path: PathBuf::from("nonexistent.html"),
        content_hash: "abcd".to_string(),
        size_bytes: 10,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };

    let policy = FreshnessPolicy::default();
    let status = engine.check_freshness(&entry, temp.path(), &policy).await;
    assert_eq!(status, FreshnessStatus::Missing);
}

#[tokio::test]
async fn test_check_freshness_content_mismatch() {
    let temp = tempfile::tempdir().unwrap();
    let engine = FreshnessEngine::new();
    let file_path = temp.path().join("doc.html");

    tokio::fs::write(&file_path, "Content A").await.unwrap();

    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:1".to_string(),
        category: IndexCategory::Artifact,
        name: "Test Doc".to_string(),
        relative_path: PathBuf::from("doc.html"),
        content_hash: "different_hash".to_string(),
        size_bytes: 9,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };

    let policy = FreshnessPolicy::default();
    let status = engine.check_freshness(&entry, temp.path(), &policy).await;

    match status {
        FreshnessStatus::Stale(StalenessReason::ContentMismatch { actual_hash, .. }) => {
            assert_eq!(actual_hash, IndexEntry::compute_sha256(b"Content A"));
        }
        other => panic!("Expected ContentMismatch, got {:?}", other),
    }
}

#[tokio::test]
async fn test_check_freshness_expired_ttl() {
    let temp = tempfile::tempdir().unwrap();
    let engine = FreshnessEngine::new();
    let file_path = temp.path().join("doc.html");

    tokio::fs::write(&file_path, "Content").await.unwrap();

    let old_time = Utc::now() - Duration::days(10);
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:1".to_string(),
        category: IndexCategory::Artifact,
        name: "Test Doc".to_string(),
        relative_path: PathBuf::from("doc.html"),
        content_hash: IndexEntry::compute_sha256(b"Content"),
        size_bytes: 7,
        created_at: old_time,
        updated_at: old_time,
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    };

    let policy = FreshnessPolicy {
        ttl_secs: Some(3600), // 1 hour
        ..Default::default()
    };

    let status = engine.check_freshness(&entry, temp.path(), &policy).await;

    match status {
        FreshnessStatus::Expired {
            elapsed_secs,
            ttl_secs,
        } => {
            assert!(elapsed_secs > 800_000);
            assert_eq!(ttl_secs, 3600);
        }
        other => panic!("Expected Expired, got {:?}", other),
    }
}

#[tokio::test]
async fn test_check_freshness_git_delta_and_dirty_tree() {
    let temp = tempfile::tempdir().unwrap();
    let repo_dir = temp.path();

    // Initialize a git repo in tempdir
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .output()
            .expect("failed to execute git")
    };

    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);

    // Create src/lib.rs and commit
    std::fs::create_dir_all(repo_dir.join("src")).unwrap();
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn foo() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Initial commit"]);

    let head1 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();

    // Create an artifact file
    let artifact_path = repo_dir.join("docs/report.html");
    std::fs::create_dir_all(repo_dir.join("docs")).unwrap();
    std::fs::write(&artifact_path, "<html>report</html>").unwrap();

    let sha = IndexEntry::compute_sha256(b"<html>report</html>");
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:rep".to_string(),
        category: IndexCategory::Artifact,
        name: "Report".to_string(),
        relative_path: PathBuf::from("docs/report.html"),
        content_hash: sha,
        size_bytes: 20,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance {
            git_commit: Some(head1.clone()),
            git_branch: Some("master".to_string()),
            ..Default::default()
        },
        metadata: serde_json::json!({}),
    };

    let engine = FreshnessEngine::new();
    let policy = FreshnessPolicy {
        scope_paths: vec!["src/**".to_string()],
        check_working_tree: true,
        invalidate_on_branch_change: false,
        ttl_secs: None,
    };

    // 1. Exactly at commit head1 with clean working tree -> Fresh
    let st1 = engine.check_freshness(&entry, repo_dir, &policy).await;
    assert_eq!(st1, FreshnessStatus::Fresh);

    // 2. Uncommitted edit in an out-of-scope file (e.g. README.md) -> Fresh
    std::fs::write(repo_dir.join("README.md"), "# Hello").unwrap();
    let st_out_of_scope = engine.check_freshness(&entry, repo_dir, &policy).await;
    assert_eq!(st_out_of_scope, FreshnessStatus::Fresh);

    // 3. Uncommitted edit in a scoped file (src/lib.rs) -> WorkingTreeDirty
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn foo_modified() {}").unwrap();
    let st_dirty = engine.check_freshness(&entry, repo_dir, &policy).await;
    match st_dirty {
        FreshnessStatus::Stale(StalenessReason::WorkingTreeDirty { modified_files }) => {
            assert!(modified_files.iter().any(|f| f.contains("src/lib.rs")));
        }
        other => panic!("Expected WorkingTreeDirty, got {:?}", other),
    }

    // 4. Commit the modification -> GitDelta
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Modify src/lib.rs"]);
    let head2 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();
    assert_ne!(head1, head2);

    let st_delta = engine.check_freshness(&entry, repo_dir, &policy).await;
    match st_delta {
        FreshnessStatus::Stale(StalenessReason::GitDelta {
            base_sha,
            head_sha,
            affected_files,
        }) => {
            assert_eq!(base_sha, head1);
            assert_eq!(head_sha, head2);
            assert!(affected_files.iter().any(|f| f.contains("src/lib.rs")));
        }
        other => panic!("Expected GitDelta, got {:?}", other),
    }
}

/// W4: a sha-anchored entry (event carried content_sha256) is immutable —
/// a changed git head must NOT stale it, while an identical entry without
/// the sha marker still goes GitDelta-stale (old behavior guarded).
#[tokio::test]
async fn test_sha_anchored_entry_exempt_from_git_head_staleness() {
    let temp = tempfile::tempdir().unwrap();
    let repo_dir = temp.path();
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .output()
            .expect("failed to execute git")
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);

    std::fs::create_dir_all(repo_dir.join("src")).unwrap();
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn foo() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Initial commit"]);
    let head1 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();

    let artifact_path = repo_dir.join("docs/report.html");
    std::fs::create_dir_all(repo_dir.join("docs")).unwrap();
    std::fs::write(&artifact_path, "<html>immutable</html>").unwrap();
    let sha = IndexEntry::compute_sha256(b"<html>immutable</html>");

    let make_entry = |sha_anchored: bool| IndexEntry {
        urn: if sha_anchored {
            "urn:kervan:artifact:test:sha-pinned".to_string()
        } else {
            "urn:kervan:artifact:test:plain".to_string()
        },
        category: IndexCategory::Artifact,
        name: "Report".to_string(),
        relative_path: PathBuf::from("docs/report.html"),
        content_hash: sha.clone(),
        size_bytes: 20,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance {
            git_commit: Some(head1.clone()),
            git_branch: Some("master".to_string()),
            ..Default::default()
        },
        metadata: if sha_anchored {
            serde_json::json!({ "content_sha256": sha })
        } else {
            serde_json::json!({})
        },
    };

    // Move the repo forward past the entries' base commit.
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn foo_changed() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Modify src/lib.rs"]);
    let head2 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();
    assert_ne!(head1, head2);

    let policy = FreshnessPolicy {
        scope_paths: vec!["src/**".to_string()],
        check_working_tree: true,
        invalidate_on_branch_change: false,
        ttl_secs: None,
    };
    let engine = FreshnessEngine::new();

    let plain = engine
        .check_freshness(&make_entry(false), repo_dir, &policy)
        .await;
    match plain {
        FreshnessStatus::Stale(StalenessReason::GitDelta { base_sha, .. }) => {
            assert_eq!(base_sha, head1, "non-sha entry must still git-stale")
        }
        other => panic!("Expected GitDelta for non-sha entry, got {:?}", other),
    }

    let pinned = engine
        .check_freshness(&make_entry(true), repo_dir, &policy)
        .await;
    assert_eq!(
        pinned,
        FreshnessStatus::Fresh,
        "sha-anchored entry must stay fresh under a changed git head"
    );
}

/// W4: in a non-git workspace, a sha-anchored entry ignores ambient
/// mtimes newer than its created_at, while a non-sha twin still reports
/// MtimeOutdated. Tampered bytes still fail the content check for both.
#[tokio::test]
async fn test_sha_anchored_entry_exempt_from_mtime_staleness() {
    let temp = tempfile::tempdir().unwrap();
    let ws = temp.path();
    // The non-git mtime scanner globs the scope; nested so
    // `artifacts/**` resolves to the artifact file itself.
    std::fs::create_dir_all(ws.join("artifacts/sub")).unwrap();
    let artifact = ws.join("artifacts/sub/out.bin");
    let content = b"cas-landed bytes";
    std::fs::write(&artifact, content).unwrap();
    let sha = IndexEntry::compute_sha256(content);

    let old_time = Utc::now() - Duration::days(10);
    let make_entry = |sha_anchored: bool| IndexEntry {
        urn: if sha_anchored {
            "urn:kervan:artifact:test:sha-pinned-mtime".to_string()
        } else {
            "urn:kervan:artifact:test:plain-mtime".to_string()
        },
        category: IndexCategory::Artifact,
        name: "Out".to_string(),
        relative_path: PathBuf::from("artifacts/sub/out.bin"),
        content_hash: sha.clone(),
        size_bytes: content.len() as u64,
        created_at: old_time,
        updated_at: old_time,
        provenance: Provenance::default(),
        metadata: if sha_anchored {
            serde_json::json!({ "content_sha256": sha })
        } else {
            serde_json::json!({})
        },
    };

    let policy = FreshnessPolicy {
        scope_paths: vec!["artifacts/**".to_string()],
        // TTL stays active for sha-anchored entries (policy-driven), so
        // disable it here to reach the mtime branch under test.
        ttl_secs: None,
        ..Default::default()
    };
    let engine = FreshnessEngine::new();

    // The artifact file's mtime is NOW, well after the entry's created_at.
    let plain = engine
        .check_freshness(&make_entry(false), ws, &policy)
        .await;
    assert!(
        matches!(
            plain,
            FreshnessStatus::Stale(StalenessReason::MtimeOutdated { .. })
        ),
        "non-sha entry must still mtime-stale, got {:?}",
        plain
    );

    let pinned = engine.check_freshness(&make_entry(true), ws, &policy).await;
    assert_eq!(
        pinned,
        FreshnessStatus::Fresh,
        "sha-anchored entry must stay fresh under an aged mtime"
    );

    // Tamper detection survives the exemption: clobbered bytes fail the
    // content check even for a sha-anchored entry.
    std::fs::write(&artifact, b"clobbered").unwrap();
    let tampered = engine.check_freshness(&make_entry(true), ws, &policy).await;
    assert!(
        matches!(
            tampered,
            FreshnessStatus::Stale(StalenessReason::ContentMismatch { .. })
        ),
        "sha-anchored entry must still detect tampered bytes, got {:?}",
        tampered
    );
}

/// Issue #418: a failed `git diff` (here: the base sha does not exist —
/// shallow clone, pruned commit, or a bad provenance entry) must NOT be
/// reported as Fresh. An indeterminate diff is stale-safe
/// PolicyViolation, never "nothing changed".
#[tokio::test]
async fn test_failed_git_diff_reports_indeterminate_not_fresh() {
    let temp = tempfile::tempdir().unwrap();
    let repo_dir = temp.path();
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .output()
            .expect("failed to execute git")
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    std::fs::write(repo_dir.join("src.rs"), "pub fn a() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Initial commit"]);
    let artifact = repo_dir.join("out.html");
    std::fs::write(&artifact, "<html>report</html>").unwrap();
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:test:indeterminate".to_string(),
        category: IndexCategory::Artifact,
        name: "Report".to_string(),
        relative_path: PathBuf::from("out.html"),
        content_hash: IndexEntry::compute_sha256(b"<html>report</html>"),
        size_bytes: 19,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance {
            // A base commit git cannot resolve: the diff fails.
            git_commit: Some("0".repeat(40)),
            git_branch: None,
            ..Default::default()
        },
        metadata: serde_json::json!({}),
    };
    let policy = FreshnessPolicy {
        ttl_secs: None,
        invalidate_on_branch_change: false,
        check_working_tree: false,
        ..Default::default()
    };

    let engine = FreshnessEngine::new();
    let status = engine.check_freshness(&entry, repo_dir, &policy).await;
    match status {
        FreshnessStatus::Stale(StalenessReason::PolicyViolation { message }) => {
            assert!(
                message.contains("indeterminate"),
                "expected indeterminate-diff message, got: {message}"
            );
        }
        other => panic!(
            "Expected PolicyViolation for failed git diff, got {:?}",
            other
        ),
    }
}

/// Issue #418: the diff cache stores only determinate results — a failed
/// diff returns `None` (and leaves the cache empty) so a transient git
/// failure is retried instead of sticking as "no files changed"; a
/// successful diff is memoized under its (base, head) key.
#[tokio::test]
async fn test_failed_git_diff_is_not_cached() {
    let temp = tempfile::tempdir().unwrap();
    let engine = FreshnessEngine::new();

    // Outside any git repository the diff cannot be determined.
    let failed = engine.get_git_diff_cached(temp.path(), "aaa", "bbb").await;
    assert!(failed.is_none(), "indeterminate diff must return None");
    assert_eq!(
        engine.diff_cache_len(),
        0,
        "a failed diff must never be cached"
    );

    // Second failure is a fresh attempt (not a memoized empty answer).
    let failed_again = engine.get_git_diff_cached(temp.path(), "aaa", "bbb").await;
    assert!(failed_again.is_none());
    assert_eq!(engine.diff_cache_len(), 0);
}

/// The determinate arm still memoizes: the same (base, head) pair is
/// computed once and served from the cache afterwards.
#[tokio::test]
async fn test_successful_git_diff_is_cached() {
    let temp = tempfile::tempdir().unwrap();
    let repo_dir = temp.path();
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(repo_dir)
            .output()
            .expect("failed to execute git")
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    std::fs::write(repo_dir.join("a.rs"), "fn a() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "c1"]);
    let head1 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();
    std::fs::write(repo_dir.join("a.rs"), "fn a_changed() {}").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "c2"]);
    let head2 = String::from_utf8_lossy(&run_git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_string();

    let engine = FreshnessEngine::new();
    let first = engine.get_git_diff_cached(repo_dir, &head1, &head2).await;
    assert_eq!(first, Some(vec!["a.rs".to_string()]));
    assert_eq!(engine.diff_cache_len(), 1, "determinate result memoized");

    // The cached answer is served for the same key even if the repo
    // directory becomes unreadable for git afterwards.
    let cached = engine
        .get_git_diff_cached(&temp.path().join("gone"), &head1, &head2)
        .await;
    assert_eq!(
        cached,
        Some(vec!["a.rs".to_string()]),
        "same key must be served from the cache"
    );
}

mod tamper_detection_tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;

    /// #454 finding 3 was deferred as won't-fix: short-circuiting the rehash
    /// when the recorded digest matches would trust the catalog record instead
    /// of the bytes, so a file edited under an unchanged record would report
    /// FRESH. This test fails the moment somebody adds that shortcut.
    #[tokio::test]
    async fn edited_file_with_unchanged_record_is_stale() {
        let temp = tempfile::tempdir().unwrap();
        let engine = FreshnessEngine::new();
        let file_path = temp.path().join("doc.html");

        tokio::fs::write(&file_path, "original bytes")
            .await
            .unwrap();
        let sha = IndexEntry::compute_sha256(b"original bytes");

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:tamper".to_string(),
            category: IndexCategory::Artifact,
            name: "Report".to_string(),
            relative_path: PathBuf::from("doc.html"),
            // Record and the recorded content-addressed identity agree.
            content_hash: sha.clone(),
            size_bytes: 14,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "content_sha256": sha }),
        };

        // Rewrite the bytes without touching the catalog record.
        tokio::fs::write(&file_path, "tampered bytes")
            .await
            .unwrap();

        let policy = FreshnessPolicy::default();
        let status = engine.check_freshness(&entry, temp.path(), &policy).await;

        match status {
            FreshnessStatus::Stale(StalenessReason::ContentMismatch { actual_hash, .. }) => {
                assert_eq!(actual_hash, IndexEntry::compute_sha256(b"tampered bytes"));
            }
            other => panic!(
                "edited file under an unchanged record must be Stale, got {:?}",
                other
            ),
        }
    }

    /// The pristine case must still report fresh, so the test above is not
    /// passing merely because the check always reports stale.
    #[tokio::test]
    async fn unedited_file_with_matching_record_is_fresh() {
        let temp = tempfile::tempdir().unwrap();
        let engine = FreshnessEngine::new();
        let file_path = temp.path().join("doc.html");

        tokio::fs::write(&file_path, "original bytes")
            .await
            .unwrap();
        let sha = IndexEntry::compute_sha256(b"original bytes");

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:pristine".to_string(),
            category: IndexCategory::Artifact,
            name: "Report".to_string(),
            relative_path: PathBuf::from("doc.html"),
            content_hash: sha.clone(),
            size_bytes: 14,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "content_sha256": sha }),
        };

        let policy = FreshnessPolicy::default();
        let status = engine.check_freshness(&entry, temp.path(), &policy).await;
        // Must be exactly Fresh. An earlier revision asserted `!= Stale(
        // ContentMismatch { expected_hash: "", actual_hash: "" })`, which is
        // vacuous: check_freshness always populates both hashes with real
        // 64-char digests, so that value is unconstructible and the assertion
        // held for Missing, Expired, Dirty and real mismatches alike.
        assert_eq!(
            status,
            FreshnessStatus::Fresh,
            "pristine file with a matching record must be Fresh"
        );
    }
}
