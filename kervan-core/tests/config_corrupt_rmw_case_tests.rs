//! Regression tests for #1182:
//! 1. A corrupt existing global config must not silently downgrade to the
//!    trust-disabled `KervanConfig::default()`.
//! 2. Permission persistence must run its load-modify-save cycle under the
//!    config lock so concurrent writers cannot lose each other's updates.
//! 3. `config.set` admission is case-insensitive, so application must be
//!    too — a mixed-case key must apply, not land in `extra` as a no-op.
//!
//! All paths are tempdir seams; the real `~/.kervan` is never touched.

use std::sync::Arc;

use kervan_core::config::{
    apply_config_mutation, load_config_from, max_parallel_tools, modify_config_file, KervanConfig,
};
use kervan_core::permissions::manager::{PermissionMode, ToolPermissionContext};
use kervan_core::permissions::persist_context_to_config_at;
use tempfile::TempDir;

/// A corrupt existing file fails closed (trust enabled) instead of
/// returning the trust-disabled default; a missing file behaves the same
/// and still seeds a fresh config on disk.
#[test]
fn corrupt_existing_config_fails_closed_not_trust_disabled() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, "{ not valid json !!").unwrap();

    let loaded = load_config_from(&path);
    assert!(
        loaded.trust_gate.enabled,
        "corrupt config must not silently disable workspace trust (#1182)"
    );

    let missing = dir.path().join("fresh.json");
    let fresh = load_config_from(&missing);
    assert!(
        fresh.trust_gate.enabled,
        "fresh install fails closed (#890)"
    );
    assert!(
        missing.exists(),
        "missing file still seeds a default config"
    );
}

/// Read-modify-write on a corrupt file is an error and leaves the corrupt
/// bytes untouched for manual repair, instead of overwriting them with
/// defaults plus the mutation.
#[test]
fn modify_config_file_refuses_to_clobber_corrupt_config() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    let corrupt = "{ not valid json !!";
    std::fs::write(&path, corrupt).unwrap();

    let res = modify_config_file(&path, |cfg| {
        cfg.max_turns = Some(3);
        Ok(())
    });
    assert!(
        res.is_err(),
        "RMW on a corrupt config must fail loud (#1182)"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        corrupt,
        "corrupt file must survive a refused RMW for manual repair"
    );
}

/// Concurrent increments through `modify_config_file` must not lose
/// updates: load, mutate, and save happen under the one config lock.
#[test]
fn concurrent_modify_config_file_updates_are_not_lost() {
    let dir = TempDir::new().unwrap();
    let path = Arc::new(dir.path().join("config.json"));
    std::fs::write(path.as_path(), r#"{"max_turns": 0}"#).unwrap();

    let threads = 8;
    let increments_per_thread = 25;
    let mut handles = Vec::new();
    for _ in 0..threads {
        let path = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            for _ in 0..increments_per_thread {
                modify_config_file(&path, |cfg| {
                    cfg.max_turns = Some(cfg.max_turns.unwrap_or(0) + 1);
                    Ok(())
                })
                .unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let loaded = load_config_from(&path);
    assert_eq!(
        loaded.max_turns,
        Some(threads * increments_per_thread),
        "every concurrent increment must survive (#1182)"
    );
}

/// The permission-persist path (`persist_context_to_config_at`, which the
/// global `persist_context_to_config` now delegates to) racing a plain
/// config RMW on another field must lose neither update.
#[test]
fn concurrent_persist_and_modify_do_not_lose_each_other() {
    let dir = TempDir::new().unwrap();
    let path = Arc::new(dir.path().join("config.json"));
    std::fs::write(path.as_path(), r#"{"max_turns": 1}"#).unwrap();

    let ctx = ToolPermissionContext {
        mode: PermissionMode::Plan,
        ..ToolPermissionContext::default()
    };
    let mut handles = Vec::new();
    for _ in 0..4 {
        let path = Arc::clone(&path);
        let ctx = ctx.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..20 {
                persist_context_to_config_at(&path, &ctx).unwrap();
            }
        }));
    }
    for _ in 0..4 {
        let path = Arc::clone(&path);
        handles.push(std::thread::spawn(move || {
            for _ in 0..20 {
                modify_config_file(&path, |cfg| {
                    cfg.max_turns = Some(42);
                    Ok(())
                })
                .unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let loaded = load_config_from(&path);
    assert_eq!(
        loaded.max_turns,
        Some(42),
        "RMW update must survive (#1182)"
    );
    assert_eq!(
        loaded.permissions.as_ref().map(|p| p.mode.clone()),
        Some(PermissionMode::Plan),
        "persisted permission context must survive the race (#1182)"
    );
}

/// Mixed-case `config.set` keys are admitted case-insensitively, so they
/// must also apply: canonical lowercase matching, with gateway leaves
/// rewritten to their serialized camelCase spelling.
#[test]
fn mixed_case_config_set_keys_actually_apply() {
    let mut cfg = KervanConfig::default();

    let res = apply_config_mutation(&mut cfg, "MAX_TURNS", serde_json::json!(7), false);
    assert!(res.is_ok(), "MAX_TURNS must mutate cleanly: {res:?}");
    assert_eq!(cfg.max_turns, Some(7), "MAX_TURNS must apply (#1182)");

    let res = apply_config_mutation(&mut cfg, "Max_Parallel_Tools", serde_json::json!(3), false);
    assert!(
        res.is_ok(),
        "Max_Parallel_Tools must mutate cleanly: {res:?}"
    );
    assert_eq!(cfg.max_parallel_tools, 3);
    assert_eq!(
        max_parallel_tools(),
        3,
        "mixed-case atomic key must update the live atomic (#1182)"
    );

    let res = apply_config_mutation(
        &mut cfg,
        "Permissions.Mode",
        serde_json::json!("Plan"),
        true,
    );
    assert!(res.is_ok(), "Permissions.Mode must mutate cleanly: {res:?}");
    assert_eq!(
        cfg.permissions.as_ref().map(|p| p.mode.clone()),
        Some(PermissionMode::Plan),
        "mixed-case privileged key must apply (#1182)"
    );

    let res = apply_config_mutation(
        &mut cfg,
        "Gateways.Whatsapp.DM_POLICY",
        serde_json::json!("deny_all"),
        false,
    );
    assert!(res.is_ok(), "odd-cased gateway key must mutate: {res:?}");
    assert_eq!(cfg.gateways.whatsapp.dm_policy, "deny_all");

    // The correctly-cased camelCase gateway spelling must keep working
    // after lowercase canonicalization folds it back to the target.
    let res = apply_config_mutation(
        &mut cfg,
        "gateways.telegram.allowedChatIds",
        serde_json::json!([42]),
        false,
    );
    assert!(res.is_ok(), "camelCase gateway key must mutate: {res:?}");
    assert_eq!(cfg.gateways.telegram.allowed_chat_ids, vec![42]);
}
