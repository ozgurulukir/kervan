//! Wire-level coverage for `permissions.setMode` (#681).
//!
//! The parser has its own unit tests, but a tested parser is not a tested
//! wire (`docs/policies/wire-or-remove.md`): the defect this pins is the *decision*
//! silently substituting `Default` and reporting success. Persistence is
//! injected, so these assert both halves — the mode does not move and config
//! is not written — without touching a socket or the real `~/.kervan`.
//!
//! Known limit: the JSON-RPC *frames* built by `scm_permissions_set_mode` are
//! not covered. Reaching them needs a `SharedState` (private fields, no test
//! constructor), so flipping the `Err` arm to answer `{"success": true}`
//! would not fail anything here. The decision, the persistence and the
//! manager state are covered; the two-frame mapping is reviewed by eye.

use super::apply_mode_update;
use kervan_core::permissions::manager::{PermissionManager, PermissionMode, ToolPermissionContext};
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

fn manager(mode: PermissionMode) -> Arc<RwLock<PermissionManager>> {
    Arc::new(RwLock::new(PermissionManager::new(ToolPermissionContext {
        mode,
        ..Default::default()
    })))
}

#[tokio::test]
async fn unsupported_mode_is_refused_without_moving_the_manager() {
    let manager = manager(PermissionMode::Plan);

    for unsupported in ["auto", "garbage", "", "acceptEdits"] {
        let persisted = Cell::new(0u32);
        let err = apply_mode_update(
            Arc::clone(&manager),
            unsupported,
            Path::new("unused.json"),
            |_, _| async { persisted.set(persisted.get() + 1) },
        )
        .await
        .expect_err("an unsupported mode must not resolve");

        assert_eq!(err, format!("Unsupported mode: {unsupported}"));
        assert_eq!(
            persisted.get(),
            0,
            "{unsupported}: config must not be written"
        );
        assert_eq!(
            manager.read().await.get_context().mode,
            PermissionMode::Plan,
            "{unsupported}: the live mode must be untouched"
        );
    }
}

#[tokio::test]
async fn supported_mode_is_applied_and_persisted_once() {
    let manager = manager(PermissionMode::Default);
    let persisted = Cell::new(0u32);

    let applied = apply_mode_update(
        Arc::clone(&manager),
        "bypass",
        Path::new("unused.json"),
        |_, _| async { persisted.set(persisted.get() + 1) },
    )
    .await
    .expect("a documented mode must resolve");

    assert_eq!(applied, PermissionMode::BypassPermissions);
    assert_eq!(persisted.get(), 1);
    assert_eq!(
        manager.read().await.get_context().mode,
        PermissionMode::BypassPermissions
    );
}
