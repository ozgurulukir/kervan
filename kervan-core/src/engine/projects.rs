//! Project registry — manages named project sessions with descriptions.
//!
//! Stored in ~/.kervan/projects.json. Each project maps a cwd to a
//! session with a human-readable description.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::sync::Mutex;

const PROJECTS_FILE: &str = "projects.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    pub cwd: String,
    pub description: String,
    pub created_at: String,
    pub last_accessed: Option<String>,
}

/// Does the directory this entry names still exist?
///
/// A registry entry is a pointer, not a guarantee (#788): `projects.json`
/// outlives the workspace it names — a `/tmp` checkout after a reboot, a renamed
/// repo, a deleted experiment — and every surface that offers the entry as
/// something to open then offers a refusal instead. One `metadata` call per
/// entry, `await`ed: this is a filesystem fact, and the daemon must not park a
/// reactor thread on it.
///
/// A path that cannot be stat'ed counts as missing, which is the safe direction:
/// the caller uses this to stop offering a tab that could only be refused
/// (`gateways/web/public/projectsPanel.js`), and "cannot tell" is not a reason to
/// promise a workspace that may not be there.
pub async fn cwd_exists(cwd: &str) -> bool {
    match tokio::fs::metadata(cwd).await {
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    }
}

pub struct ProjectRegistry {
    entries: Mutex<Vec<ProjectEntry>>,
    /// Serializes read-modify-save mutations. A snapshot must be taken and
    /// persisted under this lock, otherwise two concurrent mutations can each
    /// save a stale snapshot and lose one of the updates. The entries lock is
    /// released before the awaited save; only this lock spans it.
    save_lock: Mutex<()>,
    file_path: PathBuf,
}

impl Default for ProjectRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectRegistry {
    pub fn new() -> Self {
        // State path (#669): override, user home, then the inert sentinel.
        let file_path = crate::brand::state_path(PROJECTS_FILE);
        let entries = Self::load(&file_path);
        eprintln!("Projects: loaded {} entries", entries.len());
        Self {
            entries: Mutex::new(entries),
            save_lock: Mutex::new(()),
            file_path,
        }
    }

    /// Construct a registry backed by a specific file path (for tests and custom configs).
    pub fn new_with_path(file_path: PathBuf) -> Self {
        let entries = Self::load(&file_path);
        Self {
            entries: Mutex::new(entries),
            save_lock: Mutex::new(()),
            file_path,
        }
    }

    /// List all projects.
    pub async fn list(&self) -> Vec<ProjectEntry> {
        self.entries.lock().await.clone()
    }

    /// Find a project by cwd.
    pub async fn find_by_cwd(&self, cwd: &str) -> Option<ProjectEntry> {
        let entries = self.entries.lock().await;
        entries.iter().find(|e| e.cwd == cwd).cloned()
    }

    /// Find a project by ID prefix (must be unique match).
    pub async fn find_by_prefix(&self, prefix: &str) -> Result<ProjectEntry, String> {
        let entries = self.entries.lock().await;
        let matches: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| e.id.starts_with(prefix))
            .collect();
        match matches.len() {
            0 => Err(format!("No project matching '{}'", prefix)),
            1 => Ok(matches[0].clone()),
            n => {
                let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
                Err(format!(
                    "Ambiguous prefix '{}', matches {} projects: {}",
                    prefix,
                    n,
                    ids.join(", ")
                ))
            }
        }
    }

    /// Find a project by flexible query:
    /// 1. ID prefix match
    /// 2. Exact CWD match
    /// 3. Directory basename (e.g. "backend" matches ".../backend")
    /// 4. Case-insensitive description match
    /// 5. Canonical path match
    pub async fn find_project(&self, query: &str) -> Result<ProjectEntry, String> {
        let trimmed = query.trim();
        let trimmed = if trimmed.len() > 1 {
            trimmed.trim_end_matches('/')
        } else {
            trimmed
        };
        if trimmed.is_empty() {
            return Err("Project query cannot be empty".to_string());
        }
        let entries = self.entries.lock().await;
        if entries.is_empty() {
            return Err("No projects registered in the workspace registry".to_string());
        }

        // 1. Direct prefix / ID match
        let id_matches: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| e.id.starts_with(trimmed))
            .collect();
        if id_matches.len() == 1 {
            return Ok(id_matches[0].clone());
        }

        // 2. Exact CWD match
        if let Some(entry) = entries.iter().find(|e| e.cwd == trimmed) {
            return Ok(entry.clone());
        }

        // 3. Directory basename match (e.g. "backend" matches ".../backend")
        let basename_matches: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| {
                std::path::Path::new(&e.cwd)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(trimmed))
                    .unwrap_or(false)
            })
            .collect();
        if basename_matches.len() == 1 {
            return Ok(basename_matches[0].clone());
        } else if basename_matches.len() > 1 {
            let ids: Vec<String> = basename_matches
                .iter()
                .map(|e| format!("[{}] {}", e.id, e.cwd))
                .collect();
            return Err(format!(
                "Ambiguous project name '{}', matches: {}",
                trimmed,
                ids.join(", ")
            ));
        }

        // 4. Case-insensitive description match (exact or substring)
        let desc_exact: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| e.description.eq_ignore_ascii_case(trimmed))
            .collect();
        if desc_exact.len() == 1 {
            return Ok(desc_exact[0].clone());
        }

        let desc_contains: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| {
                e.description
                    .to_lowercase()
                    .contains(&trimmed.to_lowercase())
            })
            .collect();
        if desc_contains.len() == 1 {
            return Ok(desc_contains[0].clone());
        } else if desc_contains.len() > 1 {
            let ids: Vec<String> = desc_contains
                .iter()
                .map(|e| format!("[{}] {}", e.id, e.description))
                .collect();
            return Err(format!(
                "Ambiguous project description '{}', matches: {}",
                trimmed,
                ids.join(", ")
            ));
        }

        // 5. Canonical path match on disk
        if let Ok(canon) = std::fs::canonicalize(trimmed) {
            let canon_str = canon.to_string_lossy();
            if let Some(entry) = entries.iter().find(|e| e.cwd == canon_str.as_ref()) {
                return Ok(entry.clone());
            }
        }

        Err(format!("No registered project matching '{}'", trimmed))
    }

    /// Register a new project. Returns error if cwd already exists.
    pub async fn register(&self, cwd: String, description: String) -> Result<ProjectEntry, String> {
        let _save_guard = self.save_lock.lock().await;
        let mut entries = self.entries.lock().await;

        // Check for duplicate cwd
        if let Some(existing) = entries.iter().find(|e| e.cwd == cwd) {
            return Err(format!(
                "Project already exists: [{}] {} — use /projects {} to switch",
                existing.id, existing.description, existing.id
            ));
        }

        let entry = ProjectEntry {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            cwd,
            description,
            created_at: chrono::Utc::now().to_rfc3339(),
            last_accessed: Some(chrono::Utc::now().to_rfc3339()),
        };
        entries.push(entry.clone());
        let snapshot = entries.clone();
        drop(entries);
        self.save_atomic(&snapshot).await;
        Ok(entry)
    }

    /// Update last_accessed timestamp for a project.
    pub async fn touch(&self, cwd: &str) {
        let _save_guard = self.save_lock.lock().await;
        let mut entries = self.entries.lock().await;
        for e in entries.iter_mut() {
            if e.cwd == cwd {
                e.last_accessed = Some(chrono::Utc::now().to_rfc3339());
                break;
            }
        }
        let snapshot = entries.clone();
        drop(entries);
        self.save_atomic(&snapshot).await;
    }

    /// Update description for a project.
    pub async fn update_description(
        &self,
        id_prefix: &str,
        description: String,
    ) -> Result<(), String> {
        let _save_guard = self.save_lock.lock().await;
        let mut entries = self.entries.lock().await;
        let matches: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.starts_with(id_prefix))
            .map(|(i, _)| i)
            .collect();
        match matches.len() {
            0 => Err("Project not found".to_string()),
            1 => {
                entries[matches[0]].description = description;
                let snapshot = entries.clone();
                drop(entries);
                self.save_atomic(&snapshot).await;
                Ok(())
            }
            _ => Err("Ambiguous prefix".to_string()),
        }
    }

    /// Auto-register a project if not already registered.
    /// Returns (entry, is_new).
    pub async fn ensure_registered(
        &self,
        cwd: &str,
        description: Option<String>,
    ) -> (ProjectEntry, bool) {
        if let Some(entry) = self.find_by_cwd(cwd).await {
            self.touch(cwd).await;
            return (entry, false);
        }
        let desc = description.unwrap_or_else(|| {
            std::path::Path::new(cwd)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| cwd.to_string())
        });
        match self.register(cwd.to_string(), desc).await {
            Ok(entry) => (entry, true),
            Err(_) => {
                // Race condition: another thread registered it
                let entry = self.find_by_cwd(cwd).await.unwrap();
                (entry, false)
            }
        }
    }

    fn load(path: &PathBuf) -> Vec<ProjectEntry> {
        match std::fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    async fn save_atomic(&self, entries: &[ProjectEntry]) {
        let json = match serde_json::to_string_pretty(entries) {
            Ok(json) => json,
            Err(error) => {
                eprintln!(
                    "[projects] WARNING: could not serialize registry for {}: {}",
                    self.file_path.display(),
                    error
                );
                return;
            }
        };
        let path = self.file_path.clone();
        // Propagate the blocking result out of the worker: a failed
        // write/rename used to vanish silently and the registry quietly
        // reverted on restart (a rename failure also leaked the tmp file).
        let result = tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let tmp = path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));
            let outcome = (|| -> std::io::Result<()> {
                std::fs::write(&tmp, json.as_bytes())?;
                #[cfg(unix)]
                {
                    // Owner-only, matching the cron/config writers.
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                }
                std::fs::rename(&tmp, &path)?;
                Ok(())
            })();
            if outcome.is_err() {
                // The tmp file is uuid-named and never reused: a failed save
                // must not accumulate orphaned copies of the registry.
                let _ = std::fs::remove_file(&tmp);
            }
            outcome
        })
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        if let Err(error) = result {
            eprintln!(
                "[projects] WARNING: could not persist registry to {}: {}",
                self.file_path.display(),
                error
            );
        }
    }

    /// Re-persist the current registry under the save lock so a shutdown
    /// racing a mutation cannot leave a stale snapshot on disk (#573 finding 4).
    pub async fn flush(&self) {
        let _save = self.save_lock.lock().await;
        let entries = self.entries.lock().await.clone();
        self.save_atomic(&entries).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: without a save lock, two concurrent registrations could
    /// each snapshot the entries after their own mutation but persist in the
    /// opposite order, leaving only one entry on disk (lost update).
    #[tokio::test]
    async fn test_concurrent_registers_persist_every_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("projects.json");
        let reg = std::sync::Arc::new(ProjectRegistry::new_with_path(file.clone()));

        let mut tasks = Vec::new();
        for i in 0..20 {
            let reg = std::sync::Arc::clone(&reg);
            tasks.push(tokio::spawn(async move {
                reg.register(format!("/proj/{}", i), format!("Project {}", i))
                    .await
                    .unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }

        let reloaded = ProjectRegistry::new_with_path(file);
        assert_eq!(reloaded.list().await.len(), 20);
    }

    /// #788: an entry outlives the directory it names, and the surfaces that
    /// offer it need to know before they offer it.
    #[tokio::test]
    async fn test_cwd_exists_reports_a_gone_directory_and_a_live_one() {
        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().to_string_lossy().to_string();
        assert!(cwd_exists(&live).await, "the tempdir is a live directory");

        let gone = temp.path().join("removed").to_string_lossy().to_string();
        assert!(!cwd_exists(&gone).await, "a path that never existed");

        // A regular FILE is not a workspace either: a tab on it cannot be opened
        // by the daemon, so the sidebar must not offer one.
        let file = temp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        assert!(!cwd_exists(&file.to_string_lossy()).await);
    }

    #[tokio::test]
    async fn test_find_project_resolution_variants() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("projects.json");
        let reg = ProjectRegistry::new_with_path(file);

        let p1 = reg
            .register(
                "/workspace/apps/backend-api".to_string(),
                "Backend Core Service".to_string(),
            )
            .await
            .unwrap();

        let _p2 = reg
            .register(
                "/workspace/apps/web-client".to_string(),
                "Frontend React UI".to_string(),
            )
            .await
            .unwrap();

        // 1. Find by ID prefix
        let found = reg.find_project(&p1.id[..4]).await.unwrap();
        assert_eq!(found.id, p1.id);

        // 2. Find by directory basename
        let found_basename = reg.find_project("backend-api").await.unwrap();
        assert_eq!(found_basename.id, p1.id);

        let found_web = reg.find_project("web-client").await.unwrap();
        assert_eq!(found_web.description, "Frontend React UI");

        // 3. Find by description substring
        let found_desc = reg.find_project("React UI").await.unwrap();
        assert_eq!(found_desc.cwd, "/workspace/apps/web-client");

        // 4. Find by exact CWD
        let found_cwd = reg
            .find_project("/workspace/apps/backend-api")
            .await
            .unwrap();
        assert_eq!(found_cwd.id, p1.id);

        // 5. Trailing slash normalization
        let found_trailing_slash = reg.find_project("backend-api/").await.unwrap();
        assert_eq!(found_trailing_slash.id, p1.id);
        let found_cwd_slash = reg
            .find_project("/workspace/apps/backend-api/")
            .await
            .unwrap();
        assert_eq!(found_cwd_slash.id, p1.id);

        // 6. Query not found
        let not_found = reg.find_project("non-existent").await;
        assert!(not_found.is_err());
        assert!(not_found
            .unwrap_err()
            .contains("No registered project matching 'non-existent'"));

        // 6. Ambiguous query error
        let _p3 = reg
            .register(
                "/workspace/libs/backend-common".to_string(),
                "Backend Utilities".to_string(),
            )
            .await
            .unwrap();
        let ambig = reg.find_project("Backend").await;
        assert!(ambig.is_err());
        assert!(ambig.unwrap_err().contains("Ambiguous project"));
    }
}
