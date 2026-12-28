//! Project registry — manages named project sessions with descriptions.
//!
//! Stored in ~/.kervan/projects.json. Each project maps a cwd to a
//! session with a human-readable description.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

const PROJECTS_FILE: &str = "projects.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_accessed: Option<String>,
}

pub struct ProjectRegistry {
    entries: Mutex<Vec<ProjectEntry>>,
    /// Serializes read-modify-save mutations. A snapshot must be taken and
    /// persisted under this lock, otherwise two concurrent mutations can each
    /// save a stale snapshot and lose one of the updates. The entries lock is
    /// released before the awaited save; only this lock spans it.
    save_lock: Mutex<()>,
    file_path: PathBuf,
    /// Set by the daemon once the team manager exists. `remove` consults it so
    /// a project with a running team cannot be unregistered by any surface
    /// (IPC or `ProjectTool`) — state-only removal must not orphan a live run.
    team_manager: std::sync::RwLock<Option<Arc<crate::engine::team::TeamManager>>>,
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
        crate::log_lifecycle!(info, "Projects: loaded {} entries", entries.len());
        Self {
            entries: Mutex::new(entries),
            save_lock: Mutex::new(()),
            file_path,
            team_manager: std::sync::RwLock::new(None),
        }
    }

    /// Construct a registry backed by a specific file path (for tests and custom configs).
    pub fn new_with_path(file_path: PathBuf) -> Self {
        let entries = Self::load(&file_path);
        Self {
            entries: Mutex::new(entries),
            save_lock: Mutex::new(()),
            file_path,
            team_manager: std::sync::RwLock::new(None),
        }
    }

    /// Attach the daemon's team manager so `remove` can refuse a project with
    /// a running team. Set once at startup; absent in isolated registry tests.
    pub fn set_team_manager(&self, teams: Arc<crate::engine::team::TeamManager>) {
        *self.team_manager.write().unwrap_or_else(|e| e.into_inner()) = Some(teams);
    }

    /// The daemon's shared team manager, when attached. Late-bound on purpose:
    /// the registry is built before the manager exists, so tools holding only
    /// this handle (TeamTool publishing its runs, #1086) resolve it per call.
    pub fn team_manager(&self) -> Option<Arc<crate::engine::team::TeamManager>> {
        self.team_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// List projects in the display order every surface must share.
    ///
    /// Most-recently-accessed first, then newest-created, then id as a stable
    /// tie-break. The panel, `/projects list` and the 1-based index resolved by
    /// `projects_remove` all read this one ordering, so a row number never means
    /// two different workspaces (#869). A never-opened entry has no
    /// `last_accessed` and sorts after every visited one.
    pub async fn list(&self) -> Vec<ProjectEntry> {
        let mut entries = self.entries.lock().await.clone();
        entries.sort_by(|a, b| {
            b.last_accessed
                .cmp(&a.last_accessed)
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        entries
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
        let mut next = self.entries.lock().await.clone();

        // Check for duplicate cwd
        if let Some(existing) = next.iter().find(|e| e.cwd == cwd) {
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
        next.push(entry.clone());
        self.save_atomic(&next).await?;
        *self.entries.lock().await = next;
        Ok(entry)
    }

    /// Update last_accessed timestamp for a project.
    pub async fn touch(&self, cwd: &str) -> Result<(), String> {
        let _save_guard = self.save_lock.lock().await;
        let mut next = self.entries.lock().await.clone();
        for e in next.iter_mut() {
            if e.cwd == cwd {
                e.last_accessed = Some(chrono::Utc::now().to_rfc3339());
                break;
            }
        }
        self.save_atomic(&next).await?;
        *self.entries.lock().await = next;
        Ok(())
    }

    /// Update description for a project.
    pub async fn update_description(
        &self,
        id_prefix: &str,
        description: String,
    ) -> Result<(), String> {
        let _save_guard = self.save_lock.lock().await;
        let mut next = self.entries.lock().await.clone();
        let matches: Vec<usize> = next
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.starts_with(id_prefix))
            .map(|(i, _)| i)
            .collect();
        match matches.len() {
            0 => Err("Project not found".to_string()),
            1 => {
                next[matches[0]].description = description;
                self.save_atomic(&next).await?;
                *self.entries.lock().await = next;
                Ok(())
            }
            _ => Err("Ambiguous prefix".to_string()),
        }
    }

    /// Remove a project from the registry by exact id or unique id prefix.
    ///
    /// State only: the directory the entry names is never touched. Refuses a
    /// project with a running team, so neither the tool nor the IPC surface can
    /// orphan a live run. The entries lock is released before the team await;
    /// `save_lock` is held throughout so no registry mutation can interleave
    /// between the check and the removal.
    pub async fn remove(&self, id_prefix: &str) -> Result<ProjectEntry, String> {
        let prefix = id_prefix.trim();
        if prefix.is_empty() {
            return Err("Project id cannot be empty".to_string());
        }
        let _save_guard = self.save_lock.lock().await;
        let target = {
            let entries = self.entries.lock().await;
            // An exact id wins over prefix matching, so a prefix that happens
            // to be another project's full id can never remove both.
            let matches: Vec<ProjectEntry> = entries
                .iter()
                .filter(|e| e.id == prefix || e.id.starts_with(prefix))
                .cloned()
                .collect();
            match matches.as_slice() {
                [] => return Err(format!("No project matching '{}'", prefix)),
                [only] => only.clone(),
                many => {
                    if let Some(exact) = many.iter().find(|e| e.id == prefix) {
                        exact.clone()
                    } else {
                        let ids: Vec<&str> = many.iter().map(|e| e.id.as_str()).collect();
                        return Err(format!(
                            "Ambiguous prefix '{}', matches {} projects: {}",
                            prefix,
                            many.len(),
                            ids.join(", ")
                        ));
                    }
                }
            }
        };

        let teams = self
            .team_manager
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(teams) = teams {
            use crate::engine::team::types::TeamStatus;
            // A run's stored snapshot carries `Running` only between the
            // executor's start and epilogue stores; teams spawned but not
            // yet run read `Pending` while their live handle exists. Consult
            // both or the guard misses a just-spawned team.
            let active_ids: std::collections::HashSet<String> =
                teams.active_team_ids().await.into_iter().collect();
            let active = teams.list_teams().await.into_iter().any(|team| {
                (team.status == TeamStatus::Running || active_ids.contains(&team.id))
                    && team.cwd.as_ref().is_some_and(|cwd| {
                        std::path::Path::new(cwd) == std::path::Path::new(&target.cwd)
                    })
            });
            if active {
                return Err(format!(
                    "Cannot remove project '{}': it has an active team run. Stop the team first.",
                    target.id
                ));
            }
        }

        let mut next = self.entries.lock().await.clone();
        let index = next
            .iter()
            .position(|e| e.id == target.id)
            .ok_or_else(|| format!("Project '{}' no longer exists", target.id))?;
        let removed = next.remove(index);
        self.save_atomic(&next).await?;
        *self.entries.lock().await = next;
        Ok(removed)
    }

    /// Auto-register a project if not already registered.
    /// Returns (entry, is_new).
    pub async fn ensure_registered(
        &self,
        cwd: &str,
        description: Option<String>,
    ) -> Result<(ProjectEntry, bool), String> {
        if let Some(entry) = self.find_by_cwd(cwd).await {
            self.touch(cwd).await?;
            return Ok((entry, false));
        }
        let desc = description.unwrap_or_else(|| {
            std::path::Path::new(cwd)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| cwd.to_string())
        });
        match self.register(cwd.to_string(), desc).await {
            Ok(entry) => Ok((entry, true)),
            Err(error) => {
                // Duplicate race vs. real error: propagate instead of unwrapping a spelling-miss.
                match self.find_by_cwd(cwd).await {
                    Some(entry) => Ok((entry, false)),
                    None => Err(error),
                }
            }
        }
    }

    fn load(path: &PathBuf) -> Vec<ProjectEntry> {
        // Empty sentinel (`state_path` with no state root): read nothing.
        if path.as_os_str().is_empty() {
            return Vec::new();
        }
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            // ENOENT is a fresh registry, not corruption: no quarantine, no warning.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => {
                Self::quarantine_corrupt(path, &e.to_string());
                return Vec::new();
            }
        };
        match serde_json::from_str(&content) {
            Ok(entries) => entries,
            Err(e) => {
                Self::quarantine_corrupt(path, &e.to_string());
                Vec::new()
            }
        }
    }

    /// Move an unparseable/unreadable registry aside to
    /// `projects.json.corrupt-<timestamp>` and warn, so the next save can
    /// never overwrite the original bytes. Falls back to a copy when the
    /// rename fails, preserving the bytes aside either way.
    fn quarantine_corrupt(path: &PathBuf, reason: &str) {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| PROJECTS_FILE.to_string());
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.9fZ");
        let mut backup = path.with_file_name(format!("{file_name}.corrupt-{stamp}"));
        let mut attempt = 1;
        while backup.exists() {
            attempt += 1;
            backup = path.with_file_name(format!("{file_name}.corrupt-{stamp}-{attempt}"));
        }
        match std::fs::rename(path, &backup) {
            Ok(()) => crate::log_lifecycle!(
                warn,
                "[projects] WARNING: registry at {} is corrupt ({}); quarantined to {} and starting empty",
                path.display(),
                reason,
                backup.display()
            ),
            Err(rename_err) => match std::fs::copy(path, &backup) {
                Ok(_) => crate::log_lifecycle!(
                    warn,
                    "[projects] WARNING: registry at {} is corrupt ({}); could not move it ({rename_err}), copied it aside to {} and starting empty",
                    path.display(),
                    reason,
                    backup.display()
                ),
                Err(copy_err) => crate::log_lifecycle!(
                    warn,
                    "[projects] WARNING: registry at {} is corrupt ({}); could not preserve it aside (rename: {rename_err}; copy: {copy_err}) and starting empty",
                    path.display(),
                    reason
                ),
            },
        }
    }

    /// Persist a snapshot atomically. Returns an error on serialize or I/O
    /// failure so no mutation can report success for an unsaved change.
    async fn save_atomic(&self, entries: &[ProjectEntry]) -> Result<(), String> {
        // Empty sentinel (`state_path` with no state root): write nothing.
        if self.file_path.as_os_str().is_empty() {
            return Err("cannot persist registry: no state root configured".to_string());
        }
        let json = serde_json::to_string_pretty(entries).map_err(|error| {
            let message = format!(
                "could not serialize registry for {}: {}",
                self.file_path.display(),
                error
            );
            crate::log_lifecycle!(warn, "[projects] WARNING: {}", message);
            message
        })?;
        let path = self.file_path.clone();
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
        result.map_err(|error| {
            let message = format!(
                "could not persist registry to {}: {}",
                self.file_path.display(),
                error
            );
            crate::log_lifecycle!(warn, "[projects] WARNING: {}", message);
            message
        })
    }

    /// Re-persist the current registry under the save lock so a shutdown
    /// racing a mutation cannot leave a stale snapshot on disk (#573 finding 4).
    pub async fn flush(&self) -> Result<(), String> {
        let _save = self.save_lock.lock().await;
        let entries = self.entries.lock().await.clone();
        self.save_atomic(&entries).await
    }
}

#[cfg(test)]
#[path = "projects_tests.rs"]
mod tests;
