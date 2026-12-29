//! Regression tests for the cloned-context persist lost-update race (#1395).

use super::persist_live_context;
use super::persist_manager_context_to_config_at;
use crate::config::load_config_from;
use crate::permissions::manager::{PermissionManager, ToolPermissionContext};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::sync::RwLock;

/// Concurrent grant mutations followed by persists must never lose a grant on
/// disk: each persister re-clones the live context under the persist mutex
/// instead of writing a context cloned before the manager lock was dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_persisters_never_overwrite_newer_grants() {
    let dir = TempDir::new().unwrap();
    let path = Arc::new(dir.path().join("config.json"));
    let manager = Arc::new(RwLock::new(PermissionManager::new(
        ToolPermissionContext::default(),
    )));

    let tasks = 8;
    let grants_per_task = 8;
    let mut handles = Vec::new();
    for t in 0..tasks {
        let path = Arc::clone(&path);
        let manager = Arc::clone(&manager);
        handles.push(tokio::spawn(async move {
            for g in 0..grants_per_task {
                let tool = format!("Tool{t}_{g}");
                manager
                    .write()
                    .await
                    .add_rule("allow", "user", &tool, None)
                    .unwrap();
                persist_manager_context_to_config_at(&path, &manager)
                    .await
                    .unwrap();
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let loaded = load_config_from(&path);
    let rules = loaded
        .permissions
        .as_ref()
        .and_then(|p| p.always_allow_rules.get("user"))
        .expect("persisted allow rules must exist");
    assert_eq!(
        rules.len(),
        tasks * grants_per_task,
        "every concurrent grant must survive persistence (#1395)"
    );
}

/// The manager lock is free while the persist callback runs (#1387), and a
/// persister queued behind another sees the freshest live context (#1395).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persist_reclones_fresh_context_without_holding_manager_lock() {
    let manager = Arc::new(RwLock::new(PermissionManager::new(
        ToolPermissionContext::default(),
    )));
    manager
        .write()
        .await
        .add_rule("allow", "user", "ToolA", None)
        .unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let observed = Arc::new(Mutex::new(Vec::new()));

    let m1 = Arc::clone(&manager);
    let o1 = Arc::clone(&observed);
    let first = tokio::spawn(async move {
        persist_live_context(&m1, |ctx| {
            o1.lock()
                .unwrap()
                .push(ctx.always_allow_rules.get("user").map_or(0, Vec::len));
            let _ = entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
        })
        .await;
    });

    entered_rx.await.unwrap();
    assert!(
        manager.try_write().is_ok(),
        "manager lock must not be held across config I/O (#1387)"
    );
    manager
        .write()
        .await
        .add_rule("allow", "user", "ToolB", None)
        .unwrap();

    let m2 = Arc::clone(&manager);
    let o2 = Arc::clone(&observed);
    let second = tokio::spawn(async move {
        persist_live_context(&m2, |ctx| {
            o2.lock()
                .unwrap()
                .push(ctx.always_allow_rules.get("user").map_or(0, Vec::len));
        })
        .await;
    });
    release_tx.send(()).unwrap();
    first.await.unwrap();
    second.await.unwrap();

    assert_eq!(
        *observed.lock().unwrap(),
        vec![1, 2],
        "the second persister must clone the live context including the newer grant (#1395)"
    );
}

/// Config I/O failures propagate to the caller and leave a corrupt file
/// untouched for manual repair.
#[tokio::test]
async fn persist_manager_context_propagates_io_errors() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    let corrupt = "{ not valid json !!";
    std::fs::write(&path, corrupt).unwrap();
    let manager = RwLock::new(PermissionManager::new(ToolPermissionContext::default()));

    assert!(
        persist_manager_context_to_config_at(&path, &manager)
            .await
            .is_err(),
        "corrupt config must fail loud"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);
}
