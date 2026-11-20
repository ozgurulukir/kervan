//! Per-project memory store registry (#571).
//!
//! The daemon used to keep ONE `MemoryStore` and call `switch_project` on it
//! whenever any client switched workspace — silently re-scoping long-term
//! memory for every other connected session. This registry gives each cwd its
//! own store, so a session's memory target is fixed by the cwd it was built
//! with and is never mutated by a different session's switch.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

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
    /// Decay config stamped onto every lazily-created project store.
    /// `MemoryStore::load_for_project` hardcodes the default, so the configured
    /// value must be held here and applied at creation time.
    config: Arc<RwLock<DecayConfig>>,
    /// Global/home store for housekeeping with no session cwd in scope
    /// (cleanup, catalog, headless jobs).
    default: Arc<MemoryStore>,
}

impl MemoryStoreRegistry {
    pub fn new(default: Arc<MemoryStore>) -> Self {
        // At startup the default store already carries the operator's config
        // (applied in main.rs before the registry is assembled), so inherit it.
        let config = default.decay_config();
        Self {
            stores: Arc::new(Mutex::new(HashMap::new())),
            config: Arc::new(RwLock::new(config)),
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
        // Hold the config read lock through insertion so a concurrent reload
        // cannot stamp this store with a config it then never revisits: either
        // the reload finishes first and we read the new value, or it waits and
        // then updates this store along with every other live one.
        let config = self.config.read().unwrap_or_else(|e| e.into_inner());
        store.set_decay_config(config.clone());
        let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(stores.entry(key).or_insert(store))
    }

    /// Apply a decay config to every live store (default + all projects) and
    /// to the registry itself, so stores created after a reload inherit it too.
    pub fn set_decay_config_all(&self, config: DecayConfig) {
        let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
        *current = config.clone();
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

    #[tokio::test]
    async fn registry_inherits_config_from_default_store() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = scoped_cwd(tmp.path(), "project");
        let default = Arc::new(MemoryStore::load_with_path(tmp.path().join("global.jsonl")));
        let configured = DecayConfig {
            prompt_char_budget: 777,
            ..DecayConfig::default()
        };
        default.set_decay_config(configured.clone());

        let registry = MemoryStoreRegistry::new(default);
        let store = registry.store_for(&cwd);
        assert_eq!(store.decay_config(), configured);
    }

    #[tokio::test]
    async fn lazily_created_stores_use_configured_decay_config() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd_a = scoped_cwd(tmp.path(), "project-a");
        let cwd_b = scoped_cwd(tmp.path(), "project-b");
        let registry = test_registry(tmp.path());

        let config_a = DecayConfig {
            prompt_char_budget: 1234,
            decay_rate: 0.95,
            ..DecayConfig::default()
        };
        registry.set_decay_config_all(config_a.clone());

        // A store created after configuration carries it, not the hardcoded
        // default from `load_for_project`.
        let store_a = registry.store_for(&cwd_a);
        assert_eq!(store_a.decay_config(), config_a);

        let config_b = DecayConfig {
            prompt_char_budget: 4321,
            decay_rate: 0.85,
            ..DecayConfig::default()
        };
        registry.set_decay_config_all(config_b.clone());

        // Live stores are updated on reload...
        assert_eq!(store_a.decay_config(), config_b);
        // ...and a store created AFTER the reload gets the new config, not the
        // stale one and not the default.
        let store_b = registry.store_for(&cwd_b);
        assert_eq!(store_b.decay_config(), config_b);
        assert_ne!(store_b.decay_config(), config_a);
        assert_ne!(store_b.decay_config(), DecayConfig::default());
    }
}
