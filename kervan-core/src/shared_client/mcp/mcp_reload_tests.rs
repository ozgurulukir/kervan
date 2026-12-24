//! Bin-crate tests for #1333: `config.reload` reconciles the live MCP runtime
//! and surfaces non-reloadable MCP specs in the reload response.
//!
//! Hermetic: the reload-path tests pin `mcp_enabled = false` in the temp
//! config so discovery yields an empty set without reading the developer's
//! `~/.kervan/mcp.json`; the reconcile-path tests pass their specs explicitly
//! (`reconcile_for_reload`), which is the seam that folds MCP entries into the
//! reload body.

use super::*;
use crate::shared_client::mcp::{merge_non_reloadable, reconcile_for_reload, reload_response};
use kervan_core::config::KervanConfig;
use kervan_core::discovery::mcp_config::McpServerInfo;
use kervan_core::mcp::ServerRuntimeState;
use std::collections::HashMap;

fn unsupported_spec(name: &str) -> McpServerInfo {
    McpServerInfo {
        name: name.to_string(),
        command: None,
        args: vec![],
        server_type: "websocket".to_string(),
        url: Some("ws://127.0.0.1:9".to_string()),
        disabled: false,
        project_scope: false,
        source: "user".to_string(),
        config_path: "test".to_string(),
        env: HashMap::new(),
        headers: HashMap::new(),
    }
}

fn disabled_spec(name: &str) -> McpServerInfo {
    McpServerInfo {
        name: name.to_string(),
        command: Some("true".to_string()),
        args: vec![],
        server_type: "stdio".to_string(),
        url: None,
        disabled: true,
        project_scope: false,
        source: "user".to_string(),
        config_path: "test".to_string(),
        env: HashMap::new(),
        headers: HashMap::new(),
    }
}

/// #1333: `reload_config` must reconcile the MCP runtime. With
/// `mcp_enabled = false` the discovered set is empty, so a pre-seeded slot is
/// stopped and leaves `status_map` — cutting the reconcile call from
/// `reload_config` makes this test fail.
#[tokio::test]
async fn reload_config_applies_mcp_reconcile_to_the_live_manager() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = KervanConfig {
        mcp_enabled: false,
        ..KervanConfig::default()
    };
    cfg.save_to(&dir.path().join("config.json")).unwrap();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;

    shared
        .mcp_manager
        .reconcile(
            vec![disabled_spec("seeded")],
            kervan_core::mcp::McpLaunchConfig::from(&cfg),
        )
        .await;
    assert!(
        shared.mcp_manager.status_map().await.contains_key("seeded"),
        "fixture needs a live slot before the reload"
    );

    let resp = crate::shared_client::system::reload_config(&shared)
        .await
        .expect("reload succeeds");
    assert_eq!(resp["success"], serde_json::json!(true));
    assert!(
        shared.mcp_manager.status_map().await.is_empty(),
        "mcp_enabled=false reload must stop every MCP slot"
    );
    assert!(
        resp.get("non_reloadable_ignored").is_none(),
        "a clean reload carries no non_reloadable_ignored: {resp}"
    );
}

/// #1333: a config-level non-reloadable entry still reaches the reload
/// response through the MCP reconcile step (cutting the `config_ignored`
/// plumbing — passing `vec![]` — makes this test fail).
#[tokio::test]
async fn reload_config_keeps_config_level_non_reloadable_entries() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = KervanConfig {
        mcp_enabled: false,
        ..KervanConfig::default()
    };
    cfg.save_to(&dir.path().join("config.json")).unwrap();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;

    // A field the reload applies only on restart: `openai_base_url`.
    let mut edited = cfg.clone();
    edited.openai_base_url = Some("https://example.invalid/v1".to_string());
    edited.save_to(&dir.path().join("config.json")).unwrap();

    let resp = crate::shared_client::system::reload_config(&shared)
        .await
        .expect("reload succeeds");
    let entries = resp["non_reloadable_ignored"]
        .as_array()
        .unwrap_or_else(|| panic!("expected non_reloadable_ignored in {resp}"));
    assert!(
        entries.iter().any(|e| e
            .as_str()
            .unwrap_or_default()
            .starts_with("openai_base_url")),
        "config-level entry lost across the MCP reconcile step: {resp}"
    );
}

/// #1333: invalid specs reach the reload body via `reconcile_for_reload`, and
/// they stay visible as `Skipped` slots (a disabled spec is silent). Cutting
/// the merge inside `reconcile_for_reload` leaves `non_reloadable_ignored`
/// empty and fails this test.
#[tokio::test]
async fn reconcile_for_reload_surfaces_invalid_specs_in_the_reload_body() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = KervanConfig::default();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;

    let merged = reconcile_for_reload(
        &shared,
        &cfg,
        vec![unsupported_spec("ws"), disabled_spec("off")],
        vec!["openai_base_url (already built API client requires daemon restart)".to_string()],
    )
    .await;
    let body = reload_response(&cfg, merged);
    assert_eq!(
        body["non_reloadable_ignored"],
        serde_json::json!([
            "openai_base_url (already built API client requires daemon restart)",
            "mcp server 'ws' (transport 'websocket' not supported)",
        ]),
        "config-level entry first, then the invalid MCP spec; a disabled spec stays silent"
    );
    let statuses = shared.mcp_manager.status_map().await;
    assert_eq!(statuses["ws"].state, ServerRuntimeState::Skipped);
    assert_eq!(statuses["off"].state, ServerRuntimeState::Skipped);
}

/// #1333: `listMcpServers` runtime block — the live slot's status when one
/// exists, otherwise the synthesized state whose `reason` names the live
/// remedy (wire state strings unchanged).
#[test]
fn server_runtime_prefers_the_live_slot_and_names_the_reload_remedy() {
    let live = kervan_core::mcp::ServerStatus {
        state: ServerRuntimeState::Ready,
        tool_count: 2,
        restarts: 0,
        reason: None,
    };
    let from_slot = server_runtime(Some(&live), true);
    assert_eq!(from_slot["state"], serde_json::json!("ready"));
    assert_eq!(from_slot["tool_count"], serde_json::json!(2));

    let enabled = server_runtime(None, true);
    assert_eq!(enabled["state"], serde_json::json!("requires_restart"));
    assert!(enabled["reason"]
        .as_str()
        .unwrap_or_default()
        .contains("kervan config reload"));
    let disabled = server_runtime(None, false);
    assert_eq!(disabled["state"], serde_json::json!("disabled_by_config"));
    assert!(disabled["reason"]
        .as_str()
        .unwrap_or_default()
        .contains("mcp_enabled"));
}

/// #1333: the merge + response helpers carry MCP entries into the reload
/// body, config-level entries first, and omit the key when nothing is ignored.
#[test]
fn reload_response_carries_mcp_non_reloadable_entries() {
    let report = kervan_core::mcp::ReconcileReport {
        non_reloadable_ignored: vec![
            "mcp server 'ws' (transport 'websocket' not supported)".to_string()
        ],
        ..Default::default()
    };
    let merged = merge_non_reloadable(
        vec!["openai_base_url (already built API client requires daemon restart)".to_string()],
        &report,
    );
    assert_eq!(
        merged,
        vec![
            "openai_base_url (already built API client requires daemon restart)".to_string(),
            "mcp server 'ws' (transport 'websocket' not supported)".to_string(),
        ],
        "config-level entries keep their order, MCP entries follow"
    );

    let cfg = KervanConfig::default();
    let resp = reload_response(&cfg, merged);
    assert_eq!(
        resp["non_reloadable_ignored"],
        serde_json::json!([
            "openai_base_url (already built API client requires daemon restart)",
            "mcp server 'ws' (transport 'websocket' not supported)",
        ])
    );
    let clean = reload_response(&cfg, Vec::new());
    assert!(clean.get("non_reloadable_ignored").is_none());
}
