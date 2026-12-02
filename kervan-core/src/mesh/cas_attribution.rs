use super::cas::{extract_project_from_urn, sanitize_sha, CasStore};
use crate::mesh::peers::MeshPeer;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Default store-level byte budget for the CAS blob cache (512 MiB).
pub const DEFAULT_CAS_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Attribution-index filename inside the CAS store's own directory.
pub const CAS_ATTRIBUTION_FILE: &str = "attribution.json";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CasAttributionFile {
    version: u32,
    projects: HashMap<String, Vec<String>>,
}

/// In-memory sha -> project attribution map, loaded once at store construction (#447).
#[derive(Default)]
pub(super) struct CasAttribution {
    projects: HashMap<String, Vec<String>>,
}

impl CasAttribution {
    pub(super) fn load(root: &Path) -> Self {
        let bytes = match std::fs::read(root.join(CAS_ATTRIBUTION_FILE)) {
            Ok(b) => b,
            Err(_) => return Self::default(),
        };
        let parsed = match serde_json::from_slice::<CasAttributionFile>(&bytes) {
            Ok(f) if f.version == 1 => f,
            Ok(_) => {
                crate::log_lifecycle!(
                    warn,
                    "[cas-attribution] unknown attribution version — starting empty"
                );
                return Self::default();
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[cas-attribution] unreadable attribution file — starting empty: {e}"
                );
                return Self::default();
            }
        };
        Self {
            projects: parsed.projects,
        }
    }

    fn snapshot(&self) -> CasAttributionFile {
        CasAttributionFile {
            version: 1,
            projects: self.projects.clone(),
        }
    }

    fn record(&mut self, sha256: &str, project: &str) {
        let key = sanitize_sha(sha256);
        let entry = self.projects.entry(key).or_default();
        if !entry.iter().any(|p| p.eq_ignore_ascii_case(project)) {
            entry.push(project.to_string());
        }
    }

    fn has(&self, sha256: &str, project: &str) -> bool {
        self.projects
            .get(&sanitize_sha(sha256))
            .is_some_and(|projects| projects.iter().any(|p| p.eq_ignore_ascii_case(project)))
    }

    fn has_any(&self, sha256: &str) -> bool {
        self.projects
            .get(&sanitize_sha(sha256))
            .is_some_and(|projects| !projects.is_empty())
    }

    fn remove_all(&mut self, shas: &[String]) -> bool {
        let mut changed = false;
        for sha in shas {
            changed |= self.projects.remove(sha).is_some();
        }
        changed
    }
}

fn persist_attribution(root: &Path, snapshot: &CasAttributionFile) -> std::io::Result<()> {
    let tmp = root.join(format!(".tmp-attr-{}", uuid::Uuid::new_v4()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        serde_json::to_writer(&mut f, snapshot)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, root.join(CAS_ATTRIBUTION_FILE))
}

/// True when `peer`'s tenant allowlist covers EVERY project (`"*"` wildcard, non-Untrusted tier).
pub fn peer_allows_all_projects(peer: &MeshPeer) -> bool {
    peer.trust_tier != crate::mesh::peers::TrustTier::Untrusted
        && peer.allowed_projects.iter().any(|p| p == "*")
}

impl CasStore {
    pub fn record_attribution(&self, sha256: &str, project: &str) {
        let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
        attribution.record(sha256, project);
    }

    pub async fn attribute(&self, sha256: &str, project: &str) {
        let snapshot = {
            let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
            attribution.record(sha256, project);
            attribution.snapshot()
        };
        let root = self.root.clone();
        let persisted =
            tokio::task::spawn_blocking(move || persist_attribution(&root, &snapshot)).await;
        if let Err(e) = persisted
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
        {
            crate::log_lifecycle!(
                warn,
                "[cas-attribution] persist failed (entry stays in memory): {e}"
            );
        }
    }

    pub fn is_attributed(&self, sha256: &str, project: &str) -> bool {
        let attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
        attribution.has(sha256, project)
    }

    pub fn serve_path(&self, urn: &str, sha256: &str, allow_unattributed: bool) -> Option<PathBuf> {
        let project = extract_project_from_urn(urn)?;
        let path = self.cache_path(sha256);
        if !path.is_file() {
            return None;
        }
        let attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
        if attribution.has(sha256, &project) {
            return Some(path);
        }
        if !attribution.has_any(sha256) && allow_unattributed {
            return Some(path);
        }
        None
    }

    pub fn store_size_bytes(&self) -> u64 {
        self.blob_inventory().iter().map(|(_, size, _)| *size).sum()
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    fn blob_inventory(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut blobs = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(8..=128).contains(&name.len()) || !name.chars().all(|c| c.is_ascii_alphanumeric())
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            blobs.push((path, meta.len(), mtime));
        }
        blobs.sort_by_key(|(_, _, mtime)| *mtime);
        blobs
    }

    pub(super) fn enforce_budget(&self) {
        if self.budget_bytes == 0 {
            return;
        }
        let blobs = self.blob_inventory();
        let mut total: u64 = blobs.iter().map(|(_, size, _)| *size).sum();
        if total <= self.budget_bytes {
            return;
        }
        let mut evicted: Vec<String> = Vec::new();
        for (path, size, _) in blobs {
            if total <= self.budget_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                if let Some(name) = path.file_name() {
                    evicted.push(name.to_string_lossy().into_owned());
                }
            }
        }
        if !evicted.is_empty() {
            crate::log_lifecycle!(
                info,
                "[cas-store] budget {} bytes exceeded — evicted {} blob(s), store now {total} bytes",
                self.budget_bytes,
                evicted.len()
            );
            let snapshot = {
                let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
                attribution.remove_all(&evicted);
                attribution.snapshot()
            };
            if let Err(e) = persist_attribution(&self.root, &snapshot) {
                crate::log_lifecycle!(warn, "[cas-attribution] post-eviction persist failed: {e}");
            }
        }
    }
}
