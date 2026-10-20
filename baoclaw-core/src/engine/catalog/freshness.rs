use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::entry::IndexEntry;
use super::policy::{FreshnessPolicy, FreshnessStatus, StalenessReason};

type DiffCache = Arc<RwLock<HashMap<(String, String), Vec<String>>>>;

/// Engine for evaluating freshness, detecting git deltas, and invalidating obsolete assets.
#[derive(Clone)]
pub struct FreshnessEngine {
    /// Memoized git diff outputs: (base_sha, head_sha) -> changed_files
    diff_cache: DiffCache,
}

impl Default for FreshnessEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FreshnessEngine {
    pub fn new() -> Self {
        Self {
            diff_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Comprehensive freshness check on a catalog entry given workspace working directory and policy.
    pub async fn check_freshness(
        &self,
        entry: &IndexEntry,
        cwd: &Path,
        policy: &FreshnessPolicy,
    ) -> FreshnessStatus {
        // Entries registered with a content-addressed identity (the event
        // carried content_sha256 — CAS land or harvest backfill) are
        // immutable: their staleness basis is the bytes themselves, never the
        // git context or ambient mtimes they were parked next to (ADR #180).
        // Tamper detection, TTL, and explicit upstream dirtiness still apply.
        let sha_anchored = entry
            .metadata
            .get("content_sha256")
            .and_then(|v| v.as_str())
            .is_some();

        // 1. Verify physical file existence and content hash integrity
        let file_path = cwd.join(&entry.relative_path);
        if !file_path.exists() {
            return FreshnessStatus::Missing;
        }

        match tokio::fs::read(&file_path).await {
            Ok(bytes) => {
                let actual_hash = IndexEntry::compute_sha256(&bytes);
                if actual_hash != entry.content_hash {
                    return FreshnessStatus::Stale(StalenessReason::ContentMismatch {
                        expected_hash: entry.content_hash.clone(),
                        actual_hash,
                    });
                }
            }
            Err(_) => return FreshnessStatus::Missing,
        }

        // 2. Check Time-To-Live (TTL) expiration
        if let Some(ttl_secs) = policy.ttl_secs {
            let elapsed_secs = Utc::now()
                .signed_duration_since(entry.created_at)
                .num_seconds()
                .max(0) as u64;

            if elapsed_secs > ttl_secs {
                return FreshnessStatus::Expired {
                    elapsed_secs,
                    ttl_secs,
                };
            }
        }

        // 3. Check for explicitly flagged upstream dirtiness in metadata
        if let Some(dirty_by) = entry.metadata.get("dirty_by").and_then(|v| v.as_array()) {
            let upstream_urns: Vec<String> = dirty_by
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            if !upstream_urns.is_empty() {
                return FreshnessStatus::Dirty { upstream_urns };
            }
        }

        // 4/5. Environment-drift checks (git context, ambient mtimes) — the
        // part sha-anchored entries are exempt from.
        if sha_anchored {
            return FreshnessStatus::Fresh;
        }

        let is_git_repo = cwd.join(".git").exists();
        if is_git_repo {
            // 4a. Check branch invalidation
            if policy.invalidate_on_branch_change {
                if let Some(ref base_branch) = entry.provenance.git_branch {
                    let current_branch = self.detect_git_branch(cwd).await;
                    if let Some(ref curr) = current_branch {
                        if curr != base_branch {
                            return FreshnessStatus::Stale(StalenessReason::PolicyViolation {
                                message: format!(
                                    "Branch changed from '{}' to '{}'",
                                    base_branch, curr
                                ),
                            });
                        }
                    }
                }
            }

            // 4b. Check uncommitted working tree modifications
            if policy.check_working_tree {
                let dirty_files = self.detect_dirty_working_tree(cwd).await;
                let scoped_dirty: Vec<String> = dirty_files
                    .into_iter()
                    .filter(|p| matches_scope(p, &policy.scope_paths))
                    .collect();

                if !scoped_dirty.is_empty() {
                    return FreshnessStatus::Stale(StalenessReason::WorkingTreeDirty {
                        modified_files: scoped_dirty,
                    });
                }
            }

            // 4c. Check Git commit delta
            if let Some(ref base_commit) = entry.provenance.git_commit {
                let head_commit = self.detect_git_head(cwd).await;
                if let Some(ref head_sha) = head_commit {
                    if head_sha != base_commit {
                        let changed_files =
                            self.get_git_diff_cached(cwd, base_commit, head_sha).await;
                        let affected_files: Vec<String> = changed_files
                            .into_iter()
                            .filter(|p| matches_scope(p, &policy.scope_paths))
                            .collect();

                        if !affected_files.is_empty() {
                            return FreshnessStatus::Stale(StalenessReason::GitDelta {
                                base_sha: base_commit.clone(),
                                head_sha: head_sha.clone(),
                                affected_files,
                            });
                        }
                    }
                }
            }
        } else {
            // 5. Non-git fallback: inspect file mtimes against entry.created_at
            if let Some((stale_file, mtime)) = self
                .check_non_git_mtime(cwd, &policy.scope_paths, entry.created_at)
                .await
            {
                return FreshnessStatus::Stale(StalenessReason::MtimeOutdated {
                    source_file: stale_file,
                    source_mtime: mtime,
                    artifact_created: entry.created_at,
                });
            }
        }

        FreshnessStatus::Fresh
    }

    /// Read git HEAD commit hash.
    pub async fn detect_git_head(&self, cwd: &Path) -> Option<String> {
        let res = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("HEAD")
            .current_dir(cwd)
            .output()
            .await
            .ok()?;

        if res.status.success() {
            let s = String::from_utf8_lossy(&res.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }

    /// Read active git branch name.
    pub async fn detect_git_branch(&self, cwd: &Path) -> Option<String> {
        let res = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("--abbrev-ref")
            .arg("HEAD")
            .current_dir(cwd)
            .output()
            .await
            .ok()?;

        if res.status.success() {
            let b = String::from_utf8_lossy(&res.stdout).trim().to_string();
            if b != "HEAD" && !b.is_empty() {
                return Some(b);
            }
        }
        None
    }

    /// Detect uncommitted files in working tree via `git status --porcelain`.
    pub async fn detect_dirty_working_tree(&self, cwd: &Path) -> Vec<String> {
        let res = tokio::process::Command::new("git")
            .arg("status")
            .arg("--porcelain")
            .current_dir(cwd)
            .output()
            .await;

        let mut modified = Vec::new();
        if let Ok(out) = res {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    let trimmed = line.trim();
                    if trimmed.len() > 3 {
                        // Extract file path after status flag (e.g., " M src/main.rs" -> "src/main.rs")
                        let file_part = line[3..].trim();
                        // Handle renamed files: "R old -> new"
                        let actual_path = if let Some((_, new_path)) = file_part.split_once("->") {
                            new_path.trim()
                        } else {
                            file_part
                        };
                        modified.push(actual_path.to_string());
                    }
                }
            }
        }
        modified
    }

    /// Memoized `git diff --name-only <base>..<head>` call.
    pub async fn get_git_diff_cached(
        &self,
        cwd: &Path,
        base_sha: &str,
        head_sha: &str,
    ) -> Vec<String> {
        let cache_key = (base_sha.to_string(), head_sha.to_string());

        {
            let cache = self.diff_cache.read().await;
            if let Some(files) = cache.get(&cache_key) {
                return files.clone();
            }
        }

        let diff_range = format!("{}..{}", base_sha, head_sha);
        let res = tokio::process::Command::new("git")
            .arg("diff")
            .arg("--name-only")
            .arg(&diff_range)
            .current_dir(cwd)
            .output()
            .await;

        let files = match res {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            }
            _ => Vec::new(),
        };

        {
            let mut cache = self.diff_cache.write().await;
            cache.insert(cache_key, files.clone());
        }

        files
    }

    /// Non-git filesystem scanner checking modification times against created_at.
    async fn check_non_git_mtime(
        &self,
        cwd: &Path,
        scopes: &[String],
        created_at: DateTime<Utc>,
    ) -> Option<(String, DateTime<Utc>)> {
        if scopes.is_empty() {
            return None;
        }

        for scope in scopes {
            let pattern = cwd.join(scope).to_string_lossy().to_string();
            if let Ok(paths) = glob::glob(&pattern) {
                for entry in paths.flatten() {
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(modified) = meta.modified() {
                            let mtime: DateTime<Utc> = modified.into();
                            if mtime > created_at {
                                let rel = entry
                                    .strip_prefix(cwd)
                                    .unwrap_or(&entry)
                                    .to_string_lossy()
                                    .to_string();
                                return Some((rel, mtime));
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

/// Check whether a file path falls within any glob scope pattern.
pub fn matches_scope(path: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return true;
    }
    let norm = path.replace('\\', "/");
    for scope in scopes {
        let norm_scope = scope.replace('\\', "/");
        if let Ok(pattern) = glob::Pattern::new(&norm_scope) {
            if pattern.matches(&norm) {
                return true;
            }
        }
        let clean_prefix = norm_scope.trim_end_matches("/**").trim_end_matches("/*");
        if norm.starts_with(clean_prefix) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
    use chrono::{Duration, Utc};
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
        assert!(!matches_scope("docs/INTERNALS.md", &scopes));
    }

    #[tokio::test]
    async fn test_check_freshness_missing_file() {
        let temp = tempfile::tempdir().unwrap();
        let engine = FreshnessEngine::new();

        let entry = IndexEntry {
            urn: "urn:baoclaw:artifact:test:1".to_string(),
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
            urn: "urn:baoclaw:artifact:test:1".to_string(),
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
            urn: "urn:baoclaw:artifact:test:1".to_string(),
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
            urn: "urn:baoclaw:artifact:test:rep".to_string(),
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
                "urn:baoclaw:artifact:test:sha-pinned".to_string()
            } else {
                "urn:baoclaw:artifact:test:plain".to_string()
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
                "urn:baoclaw:artifact:test:sha-pinned-mtime".to_string()
            } else {
                "urn:baoclaw:artifact:test:plain-mtime".to_string()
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
}
