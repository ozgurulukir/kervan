//! Bin-crate tests for #1333 / #1375: `config.reload` and `config.set mcp_*`
//! reconcile the live MCP runtime and surface non-reloadable MCP specs in the
//! response.
//!
//! Hermetic: `HermeticHomes` redirects the brand state root and user home into
//! a temp dir so discovery never reads the developer's `~/.kervan/mcp.json`;
//! the reconcile-path tests pass their specs explicitly
//! (`reconcile_for_reload`), which is the seam that folds MCP entries into the
//! reload body.

use super::*;
use crate::shared_client::mcp::{
    is_mcp_config_key, merge_non_reloadable, reconcile_for_reload, reload_response,
};
use crate::shared_client::system::scm_config_set;
use kervan_core::config::KervanConfig;
use kervan_core::discovery::mcp_config::McpServerInfo;
use kervan_core::ipc::server::{IpcConnection, IpcServer, IpcWriter};
use kervan_core::mcp::ServerRuntimeState;
use kervan_core::platform::ipc;
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Mutex as TokioMutex;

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

// --- #1375: `config.set` on mcp_* keys reconciles the live runtime ---

/// `brand_home::test_env::HomeEnv` is `pub(crate)` in the lib crate, so bin
/// tests need their own process-wide lock over the same three home env vars.
static MCP_TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Redirect the brand override, `HOME` and `USERPROFILE` into a temp dir so
/// MCP discovery never reads the developer's `~/.kervan/mcp.json`.
struct HermeticHomes {
    saved: Vec<(String, Option<OsString>)>,
    _guard: MutexGuard<'static, ()>,
}

impl HermeticHomes {
    fn new(dir: &std::path::Path) -> Self {
        let guard = MCP_TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let keys = [
            (kervan_core::brand::env("HOME"), dir.join("brand")),
            ("HOME".to_string(), dir.join("home")),
            ("USERPROFILE".to_string(), dir.join("home")),
        ];
        let saved = keys
            .into_iter()
            .map(|(key, value)| {
                let previous = std::env::var_os(&key);
                std::env::set_var(&key, value);
                (key, previous)
            })
            .collect();
        Self {
            saved,
            _guard: guard,
        }
    }
}

impl Drop for HermeticHomes {
    fn drop(&mut self) {
        for (key, previous) in &self.saved {
            match previous {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

async fn loopback_ipc(dir: &std::path::Path) -> (IpcConnection, Arc<TokioMutex<IpcWriter>>) {
    let sock = dir.join("test-ipc.sock");
    let server = IpcServer::bind(&sock).await.expect("bind loopback ipc");
    let (client_res, server_res) = tokio::join!(ipc::connect(&sock), server.accept());
    let client = IpcConnection::from_stream(client_res.expect("connect loopback ipc"));
    let (_, writer) = server_res.expect("accept loopback ipc").into_split();
    (client, writer)
}

async fn recv(client: &mut IpcConnection) -> serde_json::Value {
    let msg = tokio::time::timeout(std::time::Duration::from_secs(5), client.recv_message())
        .await
        .expect("timed out waiting for IPC message")
        .expect("ipc recv error");
    serde_json::to_value(msg).unwrap()
}

/// Both reply and notification are in flight; read both and classify by shape
/// so wire ordering cannot make the assertion flaky.
async fn recv_pair(
    client: &mut IpcConnection,
    method: &str,
) -> (serde_json::Value, serde_json::Value) {
    let a = recv(client).await;
    let b = recv(client).await;
    let (resp, notif) = if a.get("result").is_some() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(notif["method"], serde_json::json!(method), "got {notif}");
    (resp, notif)
}

/// #1375: `config.set mcp_enabled=false` stops the pre-seeded live slot before
/// broadcasting `config/reloaded`, so the event no longer lies about the live
/// MCP runtime (#1355 follow-up).
#[tokio::test]
async fn config_set_mcp_key_reconciles_the_live_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let _homes = HermeticHomes::new(dir.path());
    let cfg = KervanConfig {
        mcp_enabled: true,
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
    assert!(shared.mcp_manager.status_map().await.contains_key("seeded"));

    let (mut client, writer) = loopback_ipc(dir.path()).await;
    scm_config_set(
        &shared,
        &writer,
        RequestId::Number(1),
        "mcp_enabled".to_string(),
        serde_json::json!(false),
        false,
    )
    .await;

    let (resp, notif) = recv_pair(&mut client, "config/reloaded").await;
    assert_eq!(resp["result"]["success"], serde_json::json!(true));
    assert_eq!(resp["result"]["value"], serde_json::json!(false));
    assert_eq!(notif["params"]["key"], serde_json::json!("mcp_enabled"));
    assert!(
        shared.mcp_manager.status_map().await.is_empty(),
        "config.set mcp_enabled=false must stop every MCP slot"
    );
    assert!(
        !shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mcp_enabled
    );
}

/// #1375: MCP key matching is case-insensitive like admission, and a non-MCP
/// key leaves the live MCP runtime untouched.
#[tokio::test]
async fn config_set_reconciles_mcp_keys_case_insensitively_only() {
    assert!(is_mcp_config_key("MCP_Startup_Timeout_Secs"));
    assert!(!is_mcp_config_key("tool_output_threshold_chars"));

    let dir = tempfile::tempdir().unwrap();
    let _homes = HermeticHomes::new(dir.path());
    let cfg = KervanConfig {
        mcp_enabled: true,
        ..KervanConfig::default()
    };
    cfg.save_to(&dir.path().join("config.json")).unwrap();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    // Non-MCP key: seeded slot must survive.
    shared
        .mcp_manager
        .reconcile(
            vec![disabled_spec("seeded")],
            kervan_core::mcp::McpLaunchConfig::from(&cfg),
        )
        .await;
    scm_config_set(
        &shared,
        &writer,
        RequestId::Number(1),
        "tool_output_threshold_chars".to_string(),
        serde_json::json!(123_456),
        false,
    )
    .await;
    let (resp, _) = recv_pair(&mut client, "config/reloaded").await;
    assert_eq!(resp["result"]["success"], true);
    assert!(shared.mcp_manager.status_map().await.contains_key("seeded"));

    // Mixed-case MCP key: seeded slot must be stopped by the reconcile.
    scm_config_set(
        &shared,
        &writer,
        RequestId::Number(2),
        "MCP_ENABLED".to_string(),
        serde_json::json!(false),
        false,
    )
    .await;
    let (resp, _) = recv_pair(&mut client, "config/reloaded").await;
    assert_eq!(resp["result"]["success"], true);
    assert!(shared.mcp_manager.status_map().await.is_empty());
}

/// #1375: a `config.set` on a launch knob discovers and reconciles the same
/// server set as `config.reload`, surfacing invalid specs in the response
/// instead of claiming a clean reload.
#[tokio::test]
async fn config_set_mcp_knob_reconciles_discovered_specs_and_reports_invalid_ones() {
    let dir = tempfile::tempdir().unwrap();
    let _homes = HermeticHomes::new(dir.path());
    let brand = dir.path().join("brand");
    std::fs::create_dir_all(&brand).unwrap();
    std::fs::write(
        brand.join("mcp.json"),
        r#"{"mcpServers":{"ws":{"type":"websocket","url":"ws://127.0.0.1:9"}}}"#,
    )
    .unwrap();
    let cfg = KervanConfig {
        mcp_enabled: true,
        ..KervanConfig::default()
    };
    cfg.save_to(&dir.path().join("config.json")).unwrap();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_config_set(
        &shared,
        &writer,
        RequestId::Number(1),
        "mcp_max_restarts".to_string(),
        serde_json::json!(7),
        false,
    )
    .await;
    let (resp, _) = recv_pair(&mut client, "config/reloaded").await;
    assert_eq!(resp["result"]["success"], serde_json::json!(true));
    assert_eq!(
        resp["result"]["non_reloadable_ignored"],
        serde_json::json!(["mcp server 'ws' (transport 'websocket' not supported)"])
    );
    assert_eq!(
        shared.mcp_manager.status_map().await["ws"].state,
        ServerRuntimeState::Skipped
    );
    assert_eq!(
        shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mcp_max_restarts,
        7
    );
}

/// #1375: overlapping `config.set mcp_enabled` calls must reconcile in disk
/// order. The `true` mutation discovers a large server set (slow) while the
/// later `false` mutation skips discovery entirely (fast); without end-to-end
/// serialization the slow `true` reconcile finishes last and the live runtime
/// ends up enabled while the persisted config says disabled.
#[tokio::test]
async fn concurrent_config_set_mcp_keys_reconcile_in_disk_order() {
    let dir = tempfile::tempdir().unwrap();
    let _homes = HermeticHomes::new(dir.path());
    let brand = dir.path().join("brand");
    std::fs::create_dir_all(&brand).unwrap();
    let mut servers = serde_json::Map::new();
    for i in 0..300 {
        servers.insert(
            format!("server-{i}"),
            serde_json::json!({"command": "true", "disabled": true}),
        );
    }
    std::fs::write(
        brand.join("mcp.json"),
        serde_json::json!({"mcpServers": servers}).to_string(),
    )
    .unwrap();
    let cfg = KervanConfig {
        mcp_enabled: false,
        ..KervanConfig::default()
    };
    cfg.save_to(&dir.path().join("config.json")).unwrap();
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg.clone(), None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    for round in 0..5i64 {
        let enable = scm_config_set(
            &shared,
            &writer,
            RequestId::Number(round * 2 + 1),
            "mcp_enabled".to_string(),
            serde_json::json!(true),
            false,
        );
        let disable = scm_config_set(
            &shared,
            &writer,
            RequestId::Number(round * 2 + 2),
            "mcp_enabled".to_string(),
            serde_json::json!(false),
            false,
        );
        tokio::join!(enable, disable);
        let _ = recv_pair(&mut client, "config/reloaded").await;
        let _ = recv_pair(&mut client, "config/reloaded").await;
        let enabled = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .mcp_enabled;
        assert_eq!(
            !shared.mcp_manager.status_map().await.is_empty(),
            enabled,
            "round {round}: live MCP slots must match final mcp_enabled={enabled}"
        );
    }
}
