//! Serialized persistence of the live permission context (#1395).
//!
//! Persisting a cloned `ToolPermissionContext` after releasing the manager
//! lock (#1387) can overwrite newer grants in `config.json`: a stale clone
//! landing after a fresher one regresses the on-disk config. Production
//! persisters therefore go through [`persist_manager_context_to_config_at`],
//! which re-clones the live context under a dedicated persist mutex and never
//! holds the manager lock across config I/O.

use std::path::Path;
use tokio::sync::{Mutex, RwLock};

use super::manager::{PermissionManager, ToolPermissionContext};

/// Serializes the "clone live context + write config" pair across all
/// permission persisters. Distinct from `config::CONFIG_MUTEX`, which guards
/// the config-file RMW: this lock guarantees the context written is never
/// older than one already written by a concurrent persister.
static PERSIST_MUTEX: Mutex<()> = Mutex::const_new(());

/// Run `persist` with the live context of `manager`, serialized against every
/// other permission persister.
///
/// The manager lock is acquired only to clone the context and dropped before
/// `persist` runs, so config I/O never happens under it (#1387). Holding
/// `PERSIST_MUTEX` across `persist` makes the clone-and-write pair atomic with
/// respect to other persisters: a persister that starts later always sees a
/// context at least as fresh as the last one written (#1395).
pub(crate) async fn persist_live_context<F>(manager: &RwLock<PermissionManager>, persist: F)
where
    F: FnOnce(&ToolPermissionContext),
{
    let _guard = PERSIST_MUTEX.lock().await;
    let ctx = manager.read().await.get_context();
    persist(&ctx);
}

/// Persist `manager`'s live context to `path`, serialized against concurrent
/// persisters. Returns the config I/O error so callers can report it.
pub async fn persist_manager_context_to_config_at(
    path: &Path,
    manager: &RwLock<PermissionManager>,
) -> Result<(), std::io::Error> {
    let mut error = None;
    persist_live_context(manager, |ctx| {
        error = super::persist_context_to_config_at(path, ctx).err();
    })
    .await;
    match error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Persist `manager`'s live context to the default global config path,
/// logging failures the same way as [`super::persist_context_to_config`].
pub async fn persist_manager_context_to_config(manager: &RwLock<PermissionManager>) {
    if let Err(e) =
        persist_manager_context_to_config_at(&crate::config::config_path(), manager).await
    {
        crate::log_lifecycle!(
            warn,
            "[permissions] WARN: could not persist permission context to config: {}",
            e
        );
    }
}

#[cfg(test)]
#[path = "persist_tests.rs"]
mod tests;
