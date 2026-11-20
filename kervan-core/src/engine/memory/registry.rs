//! Per-project memory store registry (#571).
//!
//! The daemon used to keep ONE `MemoryStore` and call `switch_project` on it
//! whenever any client switched workspace — silently re-scoping long-term
//! memory for every other connected session. This registry gives each cwd its
//! own store, so a session's memory target is fixed by the cwd it was built
//! with and is never mutated by a different session's switch.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::store::MemoryStore;
use super::DecayConfig;

/// Daemon-wide map of cwd → per-project memory store.
///
/// Cloning the registry shares the same map; each cwd resolves to exactly one
/// `Arc<MemoryStore>`, so an engine and the IPC memory handlers for one session
/// always observe identical entries and file paths.
#[derive(Clone)]
pub struct MemoryStoreRegistry {
    stores: Arc<Mutex<HashMap<PathBuf, Arc<MemoryStore>>>>,
    /// Global/home store for housekeeping with no session cwd in scope
    /// (cleanup, catalog, headless jobs).
    default: Arc<MemoryStore>,
}

impl MemoryStoreRegistry {
    pub fn new(default: Arc<MemoryStore>) -> Self {
        Self {
            stores: Arc::new(Mutex::new(HashMap::new())),
            default,
        }
    }

    /// The global/home store — used by the home session and housekeeping so
    /// the one cwd without its own `.kervan/` never gets a second store on the
    /// same global memory file.
    pub fn default_store(&self) -> Arc<MemoryStore> {
        Arc::clone(&self.default)
    }

    /// Get (or lazily create) the store scoped to `cwd`. The same cwd always
    /// resolves to the same `Arc`; the file read happens before the lock is
    /// taken so no blocking I/O runs while the map is held.
    pub fn store_for(&self, cwd: &Path) -> Arc<MemoryStore> {
        // A cwd without its own `.kervan/` uses global memory (mirroring
        // `MemoryStore::load_for_project`). Reuse the single default store
        // rather than opening a second store on the same memory.jsonl.
        if !cwd.join(".kervan").exists() {
            return self.default_store();
        }
        let key = cwd.to_path_buf();
        {
            let stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(store) = stores.get(&key) {
                return Arc::clone(store);
            }
        }
        let store = Arc::new(MemoryStore::load_for_project(cwd));
        let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(stores.entry(key).or_insert(store))
    }

    /// Apply a decay config to every live store (default + all projects) so a
    /// `config.reload` / `config.set` never leaves one on stale config.
    pub fn set_decay_config_all(&self, config: DecayConfig) {
        self.default.set_decay_config(config.clone());
        let stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        for store in stores.values() {
            store.set_decay_config(config.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scoped_cwd(root: &Path, name: &str) -> PathBuf {
        let cwd = root.join(name);
        std::fs::create_dir_all(cwd.join(".kervan")).unwrap();
        cwd
    }

    fn test_registry(root: &Path) -> MemoryStoreRegistry {
        let default = Arc::new(MemoryStore::load_with_path(root.join("global.jsonl")));
        MemoryStoreRegistry::new(default)
    }

    #[tokio::test]
    async fn switching_one_session_does_not_retarget_another() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd_a = scoped_cwd(tmp.path(), "project-a");
        let cwd_b = scoped_cwd(tmp.path(), "project-b");
        let cwd_c = scoped_cwd(tmp.path(), "project-c");
        let registry = test_registry(tmp.path());

        // Two sessions on different cwds get independent memory targets.
        let session_a = registry.store_for(&cwd_a);
        let session_b = registry.store_for(&cwd_b);
        assert_ne!(session_a.file_path().await, session_b.file_path().await);
        let b_target = session_b.file_path().await;

        // "Switch" session A to project C by rebinding it to the new cwd — the
        // equivalent of `switch_shared_client` building a new engine for C.
        let session_a_switched = registry.store_for(&cwd_c);
        assert_eq!(
            session_a_switched.file_path().await,
            cwd_c.join(".kervan").join("memory.jsonl")
        );

        // Session B's target is unchanged by A's switch: no cross-session
        // mutation of a daemon-wide store.
        assert_eq!(session_b.file_path().await, b_target);
        assert_eq!(b_target, cwd_b.join(".kervan").join("memory.jsonl"));
    }

    #[tokio::test]
    async fn cwds_without_project_memory_share_the_global_store() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd_a = tmp.path().join("no-kervan-a");
        let cwd_b = tmp.path().join("no-kervan-b");
        std::fs::create_dir_all(&cwd_a).unwrap();
        std::fs::create_dir_all(&cwd_b).unwrap();
        let registry = test_registry(tmp.path());
        let a = registry.store_for(&cwd_a);
        let b = registry.store_for(&cwd_b);
        let default = registry.default_store();
        assert!(Arc::ptr_eq(&a, &default));
        assert!(Arc::ptr_eq(&b, &default));
    }

    #[tokio::test]
    async fn same_cwd_resolves_to_the_same_store() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = scoped_cwd(tmp.path(), "project");
        let registry = test_registry(tmp.path());
        let a = registry.store_for(&cwd);
        let b = registry.store_for(&cwd);
        assert!(Arc::ptr_eq(&a, &b));
    }
}
