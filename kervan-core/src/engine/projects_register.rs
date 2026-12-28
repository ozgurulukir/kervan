//! Project registration helpers: exact and canonical-identity dedupe (#1436).
//!
//! `register` keeps exact-string cwd semantics because `ensure_registered` and
//! legacy persisted entries rely on it; surfaces that resolve paths on disk
//! use `register_canonical` so spelling variants cannot create duplicate rows.

use super::{ProjectEntry, ProjectRegistry};
use std::path::{Component, Path, PathBuf};

impl ProjectRegistry {
    /// Register a new project with exact-string duplicate detection.
    pub async fn register(&self, cwd: String, description: String) -> Result<ProjectEntry, String> {
        self.register_inner(cwd, description, false).await
    }

    /// Register a canonicalized existing directory, rejecting any entry whose
    /// stored cwd resolves to the same directory (trailing slash, `./`, `../`,
    /// symlink, or an already-canonical spelling).
    pub async fn register_canonical(
        &self,
        canonical_cwd: String,
        description: String,
    ) -> Result<ProjectEntry, String> {
        self.register_inner(canonical_cwd, description, true).await
    }

    async fn register_inner(
        &self,
        cwd: String,
        description: String,
        canonical: bool,
    ) -> Result<ProjectEntry, String> {
        let _save_guard = self.save_lock.lock().await;
        let mut next = self.entries.lock().await.clone();

        let duplicate = if canonical {
            let target = Path::new(&cwd);
            let mut found = None;
            for entry in &next {
                if same_directory(target, &entry.cwd).await {
                    found = Some(entry.clone());
                    break;
                }
            }
            found
        } else {
            next.iter().find(|e| e.cwd == cwd).cloned()
        };
        if let Some(existing) = duplicate {
            return Err(format!(
                "Project already exists: [{}] {} — use /projects {} to switch",
                existing.id, existing.description, existing.id
            ));
        }

        // 8 hex chars is a 32-bit namespace; regenerate on collision instead
        // of silently overwriting an existing project's id prefix.
        let id = (0..16)
            .map(|_| uuid::Uuid::new_v4().to_string()[..8].to_string())
            .find(|candidate| !next.iter().any(|e| e.id == *candidate))
            .ok_or_else(|| "could not allocate a unique project id".to_string())?;

        let entry = ProjectEntry {
            id,
            cwd,
            description,
            created_at: chrono::Utc::now().to_rfc3339(),
            last_accessed: Some(chrono::Utc::now().to_rfc3339()),
        };
        next.push(entry.clone());
        self.save_atomic(&next).await?;
        *self.entries.lock().await = next;
        Ok(entry)
    }
}

/// Whether a canonical path and a stored cwd name the same directory.
/// Both sides use operator spelling so Windows verbatim `\\?\` paths do not
/// create duplicate rows for one directory. Falls back to lexical
/// normalization when the stored path is no longer present on disk (legacy or
/// stale entries).
async fn same_directory(canonical: &Path, stored: &str) -> bool {
    if canonical == Path::new(stored) {
        return true;
    }
    if let Ok(existing) = tokio::fs::canonicalize(stored).await {
        return crate::platform::canonical::simplify_verbatim_prefix(existing) == canonical;
    }
    normalize_lexical(canonical) == normalize_lexical(Path::new(stored))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
#[path = "projects_register_tests.rs"]
mod tests;
