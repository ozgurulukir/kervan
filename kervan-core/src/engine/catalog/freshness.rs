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

        // The bytes are re-hashed on every check, deliberately (#454).
        //
        // Finding 3 proposed short-circuiting this when the recorded
        // `content_sha256` equals `entry.content_hash`, to save the read. That
        // would make the catalog record the authority instead of the file: a
        // tampered file whose record was left untouched would then report
        // FRESH, which is precisely the failure this check exists to catch.
        // A sha-anchored entry is immutable in its *staleness basis*, not in
        // its verification. Cost is one read plus one hash per check; the
        // alternative is a silent integrity hole. Guarded by
        // `tamper_detection_tests::edited_file_with_unchanged_record_is_stale`.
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
                        match self.get_git_diff_cached(cwd, base_commit, head_sha).await {
                            Some(changed_files) => {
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
                            None => {
                                // Indeterminate diff (git spawn failure or
                                // non-zero exit — index.lock contention,
                                // shallow clone, pruned commit). Never report
                                // Fresh here: an unproven "nothing changed"
                                // would pin a provably stale deliverable at
                                // Fresh for the daemon's lifetime.
                                return FreshnessStatus::Stale(StalenessReason::PolicyViolation {
                                    message: format!(
                                        "git diff {base_commit}..{head_sha} could not be determined; freshness is indeterminate (treated as stale)"
                                    ),
                                });
                            }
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
        let res = crate::platform::process::tokio_command("git")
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
        let res = crate::platform::process::tokio_command("git")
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
        let res = crate::platform::process::tokio_command("git")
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

    /// Memoized `git diff --name-only <base>..<head>` call. `None` means the
    /// diff could not be determined (spawn failure or non-zero git exit —
    /// e.g. an `index.lock` held by a concurrent agent, a shallow clone
    /// missing the base commit, a pruned commit). A failure is NEVER cached
    /// under `(base_sha, head_sha)`: an indeterminate answer must be retried
    /// on the next check instead of pinning "no files changed" for the
    /// daemon's lifetime.
    pub async fn get_git_diff_cached(
        &self,
        cwd: &Path,
        base_sha: &str,
        head_sha: &str,
    ) -> Option<Vec<String>> {
        let cache_key = (base_sha.to_string(), head_sha.to_string());

        {
            let cache = self.diff_cache.read().await;
            if let Some(files) = cache.get(&cache_key) {
                return Some(files.clone());
            }
        }

        let diff_range = format!("{}..{}", base_sha, head_sha);
        let res = crate::platform::process::tokio_command("git")
            .arg("diff")
            .arg("--name-only")
            .arg(&diff_range)
            .current_dir(cwd)
            .output()
            .await
            .ok()?;

        if !res.status.success() {
            crate::log_lifecycle!(
                warn,
                "[freshness] git diff {diff_range} failed ({}): {} — freshness left indeterminate",
                res.status,
                String::from_utf8_lossy(&res.stderr).trim()
            );
            return None;
        }

        let text = String::from_utf8_lossy(&res.stdout);
        let files: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();

        {
            let mut cache = self.diff_cache.write().await;
            cache.insert(cache_key, files.clone());
        }

        Some(files)
    }

    /// Number of memoized diff results. Public introspection accessor used to
    /// confirm failures are not cached while determinate results are.
    pub fn diff_cache_len(&self) -> usize {
        self.diff_cache.try_read().map(|c| c.len()).unwrap_or(0)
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
