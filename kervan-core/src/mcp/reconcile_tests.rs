//! Regression tests for #1333: live MCP config reconciliation.
//!
//! `config reload` must apply MCP server additions, edits and removals to the
//! live `ConnectionManager` without a daemon restart — spawning new servers,
//! rebuilding changed ones, stopping removed ones and withdrawing their tool
//! buckets from the attached `ToolRegistry`. Specs that can never spawn must
//! surface in `non_reloadable_ignored`, not vanish silently.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::mcp::launch::skip_reason;
use crate::mcp::manager::{ConnectionManager, ServerRuntimeState, ServerStatus};
use crate::tools::registry::ToolRegistry;

/// A fake stdio MCP server answering initialize/tools/list with the tool
/// names baked into `tools`.
fn write_fake_server(dir: &Path, file: &str, tools: &[&str]) -> PathBuf {
    let list = tools
        .iter()
        .map(|t| format!("{{\"name\":\"{t}\",\"inputSchema\":{{}}}}"))
        .collect::<Vec<_>>()
        .join(",");
    let body = format!(
        r#"#!/bin/sh
id_of() {{ printf '%s' "$1" | grep -o '"id":[0-9]*' | head -1 | cut -d: -f2; }}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(id_of "$line")
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2024-11-05","capabilities":{{}},"serverInfo":{{"name":"fake","version":"1"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      id=$(id_of "$line")
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{list}]}}}}\n' "$id"
      ;;
  esac
done
"#
    );
    let path = dir.join(file);
    std::fs::write(&path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// `write_fake_server` plus a line per spawn in `log`, so a test can tell how
/// many stdio children a reconcile actually launched.
fn write_spawn_counting_server(dir: &Path, file: &str, log: &Path, tools: &[&str]) -> PathBuf {
    let path = write_fake_server(dir, file, tools);
    let body = std::fs::read_to_string(&path).unwrap();
    let body = body.replacen(
        "#!/bin/sh\n",
        &format!("#!/bin/sh\necho $$ >> '{}'\n", log.display()),
        1,
    );
    std::fs::write(&path, body).unwrap();
    path
}

fn server_entry(name: &str, command: &Path) -> McpServerInfo {
    McpServerInfo {
        name: name.to_string(),
        command: Some(command.to_string_lossy().into_owned()),
        args: vec![],
        server_type: "stdio".to_string(),
        url: None,
        disabled: false,
        project_scope: false,
        source: "user".to_string(),
        config_path: "test".to_string(),
        env: HashMap::new(),
        headers: HashMap::new(),
    }
}

fn test_cfg() -> McpLaunchConfig {
    McpLaunchConfig {
        call_timeout: Duration::from_secs(5),
        ..McpLaunchConfig::default()
    }
}

/// Poll until `server` reaches a terminal state (Ready or Failed).
async fn settle(manager: &Arc<ConnectionManager>, server: &str) -> ServerStatus {
    for _ in 0..300 {
        if let Some(st) = manager.status_map().await.get(server) {
            if matches!(
                st.state,
                ServerRuntimeState::Ready | ServerRuntimeState::Failed
            ) {
                return st.clone();
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("slot '{server}' never settled");
}

/// Registry tool names, sorted.
fn tool_names(registry: &crate::tools::registry::ToolRegistryHandle) -> Vec<String> {
    let mut names: Vec<String> = registry
        .snapshot()
        .iter()
        .map(|t| t.name().to_string())
        .collect();
    names.sort();
    names
}

/// Poll until the registry carries every name in `expected` (and none of
/// `absent`).
async fn wait_for_tools(
    registry: &crate::tools::registry::ToolRegistryHandle,
    expected: &[&str],
    absent: &[&str],
) {
    for _ in 0..300 {
        let names = tool_names(registry);
        let has_all = expected.iter().all(|e| names.iter().any(|n| n == e));
        let lacks_all = absent.iter().all(|a| !names.iter().any(|n| n == a));
        if has_all && lacks_all {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "registry never converged to expected={expected:?} absent={absent:?}; got {:?}",
        tool_names(registry)
    );
}

/// #1333: the whole reconcile lifecycle through one manager: start a new
/// server, leave an identical spec alone, rebuild a changed spec, stop a
/// removed one — and withdraw exactly the stopped server's tool bucket.
#[tokio::test]
async fn reconcile_adds_restarts_stops_and_withdraws_tools() {
    let dir = tempfile::TempDir::new().unwrap();
    let a_cmd = write_fake_server(dir.path(), "a.sh", &["alpha", "beta"]);
    let b_cmd = write_fake_server(dir.path(), "b.sh", &["gamma"]);

    let cfg = test_cfg();
    let manager =
        ConnectionManager::start_all(vec![server_entry("a", &a_cmd)], cfg.clone(), None).await;
    let registry = ToolRegistry::new(vec![]);
    manager.attach_registry(registry.clone());
    assert_eq!(manager.boot_and_register().await, 2);
    wait_for_tools(&registry, &["mcp__a__alpha", "mcp__a__beta"], &[]).await;

    // Add `b`; `a` is untouched (identical spec → no reconnect).
    let report = manager
        .reconcile(
            vec![server_entry("a", &a_cmd), server_entry("b", &b_cmd)],
            cfg.clone(),
        )
        .await;
    assert_eq!(report.started, vec!["b".to_string()]);
    assert_eq!(report.unchanged, vec!["a".to_string()]);
    assert!(report.restarted.is_empty());
    assert!(report.stopped.is_empty());
    assert!(report.non_reloadable_ignored.is_empty());
    assert_eq!(settle(&manager, "b").await.state, ServerRuntimeState::Ready);
    wait_for_tools(&registry, &["mcp__b__gamma"], &[]).await;

    // Change `b` (an extra arg) and drop `a`: `a` stops and its bucket goes.
    let mut changed_b = server_entry("b", &b_cmd);
    changed_b.args = vec!["--changed".to_string()];
    let report = manager.reconcile(vec![changed_b], cfg.clone()).await;
    assert_eq!(report.stopped, vec!["a".to_string()]);
    assert_eq!(report.restarted, vec!["b".to_string()]);
    assert!(report.started.is_empty());
    assert_eq!(settle(&manager, "b").await.state, ServerRuntimeState::Ready);
    wait_for_tools(
        &registry,
        &["mcp__b__gamma"],
        &["mcp__a__alpha", "mcp__a__beta"],
    )
    .await;
    assert!(
        !manager.status_map().await.contains_key("a"),
        "the stopped server must leave status_map"
    );

    // A launch-knob change alone restarts the slot too (#1333).
    let report = manager
        .reconcile(
            vec![{
                let mut b = server_entry("b", &b_cmd);
                b.args = vec!["--changed".to_string()];
                b
            }],
            McpLaunchConfig {
                max_restarts: cfg.max_restarts + 1,
                ..cfg.clone()
            },
        )
        .await;
    assert_eq!(report.restarted, vec!["b".to_string()]);

    // Everything removed (`mcp_enabled = false` arrives here as an empty set):
    // the last bucket is withdrawn too.
    let report = manager.reconcile(vec![], cfg).await;
    assert_eq!(report.stopped, vec!["b".to_string()]);
    wait_for_tools(&registry, &[], &["mcp__b__gamma"]).await;
    let statuses = manager.status_map().await;
    assert!(statuses.is_empty(), "no slots may survive: {statuses:?}");
    manager.shutdown_all().await;
}

/// #1333: an unchanged spec is a strict no-op — the slot keeps its identity
/// and its connection.
#[tokio::test]
async fn reconcile_with_identical_specs_touches_nothing() {
    let dir = tempfile::TempDir::new().unwrap();
    let cmd = write_fake_server(dir.path(), "ok.sh", &["only"]);
    let cfg = test_cfg();
    let manager =
        ConnectionManager::start_all(vec![server_entry("s", &cmd)], cfg.clone(), None).await;
    assert_eq!(settle(&manager, "s").await.state, ServerRuntimeState::Ready);
    let before: Arc<ServerSlot> = manager
        .slots
        .read()
        .await
        .get("s")
        .cloned()
        .expect("slot exists");

    let report = manager.reconcile(vec![server_entry("s", &cmd)], cfg).await;
    assert_eq!(report.unchanged, vec!["s".to_string()]);
    assert!(report.started.is_empty() && report.restarted.is_empty());
    assert!(report.stopped.is_empty() && report.skipped.is_empty());
    let after = manager
        .slots
        .read()
        .await
        .get("s")
        .cloned()
        .expect("slot exists");
    assert!(
        Arc::ptr_eq(&before, &after),
        "an unchanged spec must keep the very same slot (no reconnect)"
    );
    manager.shutdown_all().await;
}

/// #1333: a spec that can never spawn is installed as a `Skipped` slot (so
/// `listMcpServers` still shows it with its reason) AND named in
/// `non_reloadable_ignored`; a merely disabled spec is skipped quietly.
#[tokio::test]
async fn reconcile_reports_specs_that_cannot_be_applied_live() {
    let dir = tempfile::TempDir::new().unwrap();
    let cmd = write_fake_server(dir.path(), "ok.sh", &["t1"]);
    let cfg = test_cfg();
    let manager = ConnectionManager::start_all(vec![], cfg.clone(), None).await;

    let mut unsupported = server_entry("ws", &cmd);
    unsupported.server_type = "websocket".to_string();
    let mut disabled = server_entry("off", &cmd);
    disabled.disabled = true;

    let report = manager
        .reconcile(vec![unsupported, disabled, server_entry("live", &cmd)], cfg)
        .await;
    assert_eq!(
        report.non_reloadable_ignored,
        vec!["mcp server 'ws' (transport 'websocket' not supported)".to_string()],
        "the unsupported spec must surface; the disabled one must not"
    );
    assert_eq!(
        report.skipped,
        vec!["off".to_string(), "ws".to_string()],
        "both non-spawning specs are installed as Skipped slots"
    );
    assert_eq!(report.started, vec!["live".to_string()]);

    let statuses = manager.status_map().await;
    assert_eq!(statuses["ws"].state, ServerRuntimeState::Skipped);
    assert!(statuses["ws"]
        .reason
        .as_deref()
        .unwrap_or_default()
        .contains("not supported"));
    assert_eq!(statuses["off"].state, ServerRuntimeState::Skipped);
    assert_eq!(statuses["off"].reason.as_deref(), Some("disabled"));
    assert_eq!(
        settle(&manager, "live").await.state,
        ServerRuntimeState::Ready
    );
    manager.shutdown_all().await;
}

/// #1333: every `skip_reason` branch (shared by boot `start_all` and
/// `reconcile`) — a spec that cannot spawn always says why.
#[test]
fn skip_reason_covers_every_unusable_spec() {
    let base = server_entry("s", Path::new("/bin/true"));
    assert_eq!(skip_reason(&base), None);

    let mut disabled = base.clone();
    disabled.disabled = true;
    assert_eq!(skip_reason(&disabled).as_deref(), Some("disabled"));

    for command in [None, Some(String::new())] {
        let mut no_cmd = base.clone();
        no_cmd.command = command;
        assert_eq!(
            skip_reason(&no_cmd).as_deref(),
            Some("stdio server missing command")
        );
    }

    let mut http = base.clone();
    http.server_type = "http".to_string();
    http.command = None;
    assert_eq!(
        skip_reason(&http).as_deref(),
        Some("http server missing http(s) url")
    );
    http.url = Some("ftp:/not-http".to_string());
    assert_eq!(
        skip_reason(&http).as_deref(),
        Some("http server missing http(s) url")
    );
    http.url = Some("https://example.invalid/mcp".to_string());
    assert_eq!(skip_reason(&http), None);

    let mut unsupported = base;
    unsupported.server_type = "websocket".to_string();
    assert_eq!(
        skip_reason(&unsupported).as_deref(),
        Some("transport 'websocket' not supported")
    );
}

/// #1333: stopping a server releases its registry-name claims, so a later
/// server whose sanitized name collides can claim the same tool name (#459).
/// Without `release_claims` the new server's tool is refused and never lands.
#[tokio::test]
async fn stop_releases_name_claims_for_a_colliding_server() {
    let dir = tempfile::TempDir::new().unwrap();
    let cmd = write_fake_server(dir.path(), "c.sh", &["only"]);
    let cfg = test_cfg();
    let manager =
        ConnectionManager::start_all(vec![server_entry("a_b", &cmd)], cfg.clone(), None).await;
    let registry = ToolRegistry::new(vec![]);
    manager.attach_registry(registry.clone());
    assert_eq!(manager.boot_and_register().await, 1);
    wait_for_tools(&registry, &["mcp__a_b__only"], &[]).await;

    // `a b` sanitizes to the same `a_b` segment, so the two servers collide on
    // the registry name `mcp__a_b__only`. Swap them in one reconcile.
    let report = manager
        .reconcile(vec![server_entry("a b", &cmd)], cfg)
        .await;
    assert_eq!(report.stopped, vec!["a_b".to_string()]);
    assert_eq!(report.started, vec!["a b".to_string()]);
    assert!(
        !tool_names(&registry).contains(&"mcp__a_b__only".to_string()),
        "the stopped server's bucket must be withdrawn: {:?}",
        tool_names(&registry)
    );
    assert_eq!(
        settle(&manager, "a b").await.state,
        ServerRuntimeState::Ready
    );
    wait_for_tools(&registry, &["mcp__a_b__only"], &[]).await;
    manager.shutdown_all().await;
}

/// #1333: a slot torn down by `reconcile` never republishes its catalog —
/// the `stopped` guard in `republish_server` refuses it even when called
/// directly after the teardown withdrew the bucket.
#[tokio::test]
async fn stopped_slot_never_republishes_into_the_registry() {
    let dir = tempfile::TempDir::new().unwrap();
    let cmd = write_fake_server(dir.path(), "r.sh", &["t1"]);
    let cfg = test_cfg();
    let manager =
        ConnectionManager::start_all(vec![server_entry("r", &cmd)], cfg.clone(), None).await;
    let registry = ToolRegistry::new(vec![]);
    manager.attach_registry(registry.clone());
    assert_eq!(manager.boot_and_register().await, 1);
    wait_for_tools(&registry, &["mcp__r__t1"], &[]).await;

    let slot: Arc<ServerSlot> = manager
        .slots
        .read()
        .await
        .get("r")
        .cloned()
        .expect("slot exists");
    let report = manager.reconcile(vec![], cfg).await;
    assert_eq!(report.stopped, vec!["r".to_string()]);
    assert!(slot.is_stopped(), "teardown must flip the stopped flag");
    {
        // A torn-down slot must not be left `Ready` with its client detached —
        // `call_tool_cancellable` would panic on `expect("Ready slot ...")`.
        let g = slot.lock_inner();
        assert_eq!(
            g.state,
            ServerRuntimeState::Disconnected,
            "teardown must leave Ready before dropping the client"
        );
        assert!(g.client.is_none(), "the live client must be detached");
    }
    wait_for_tools(&registry, &[], &["mcp__r__t1"]).await;

    // The dead slot still holds its catalog in `tool_defs`, so a republish
    // without the guard would resurrect the bucket.
    manager.republish_server(&slot);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        tool_names(&registry).is_empty(),
        "a stopped slot republished into the live registry: {:?}",
        tool_names(&registry)
    );
    manager.shutdown_all().await;
}

/// A stdio server that never answers: records its pid and sleeps for good.
/// Linux-only fixture: the test probes `/proc/<pid>`.
#[cfg(target_os = "linux")]
/// `exec` keeps the pid and leaves no grandchild behind, so the only way the
/// pid disappears is a real kill (or stdin never being read at all).
fn write_hung_server(dir: &Path, file: &str) -> (PathBuf, PathBuf) {
    let pidfile = dir.join(format!("{file}.pid"));
    let body = format!(
        "#!/bin/sh\necho $$ > '{}'\nexec sleep 120\n",
        pidfile.display()
    );
    let path = dir.join(file);
    std::fs::write(&path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    (path, pidfile)
}

/// #1333: stopping a slot that is still handshaking must reap the spawned
/// child. Aborting the supervisor there would drop a half-built client
/// without closing its transport, leaving an orphaned process behind.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn stopping_a_connecting_slot_reaps_its_child() {
    let dir = tempfile::TempDir::new().unwrap();
    let (cmd, pidfile) = write_hung_server(dir.path(), "hang.sh");
    let cfg = McpLaunchConfig {
        startup_timeout: Duration::from_millis(300),
        call_timeout: Duration::from_millis(300),
        ..McpLaunchConfig::default()
    };
    let manager = ConnectionManager::start_all(vec![], cfg.clone(), None).await;
    let report = manager
        .reconcile(vec![server_entry("hang", &cmd)], cfg.clone())
        .await;
    assert_eq!(report.started, vec!["hang".to_string()]);

    // Wait for the child to spawn and publish its pid.
    let mut pid = None;
    for _ in 0..300 {
        if let Ok(text) = std::fs::read_to_string(&pidfile) {
            if let Ok(p) = text.trim().parse::<u32>() {
                pid = Some(p);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = pid.expect("the hung server must have spawned");
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "child {pid} should be alive before the teardown"
    );

    // Tear the slot down while it is still Connecting.
    let report = manager.reconcile(vec![], cfg).await;
    assert_eq!(report.stopped, vec!["hang".to_string()]);

    // The teardown must kill the child (graceful close waits up to 2 s, then
    // force-kills); the fixture itself sleeps for 120 s, so it cannot exit on
    // its own inside this window.
    let mut reaped = false;
    for _ in 0..240 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            reaped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(reaped, "child {pid} outlived the slot teardown (orphaned)");
    manager.shutdown_all().await;
}

/// #1333: concurrent `config.reload` RPCs must serialize on `reconcile_lock`.
/// Without it both reconciles snapshot the same live slot, each stop it and
/// each install a replacement; the loser's supervisor and stdio child leak
/// for the lifetime of the daemon and its tool bucket can republish stale.
#[tokio::test]
async fn concurrent_reconciles_serialize_and_spawn_one_replacement() {
    let dir = tempfile::TempDir::new().unwrap();
    let first_cmd = write_fake_server(dir.path(), "first.sh", &["alpha"]);
    let spawn_log = dir.path().join("spawns.log");
    let second_cmd = write_spawn_counting_server(dir.path(), "second.sh", &spawn_log, &["beta"]);
    let cfg = test_cfg();
    let manager =
        ConnectionManager::start_all(vec![server_entry("s", &first_cmd)], cfg.clone(), None).await;
    let registry = ToolRegistry::new(vec![]);
    manager.attach_registry(registry.clone());
    assert_eq!(manager.boot_and_register().await, 1);
    wait_for_tools(&registry, &["mcp__s__alpha"], &[]).await;

    let mut changed = server_entry("s", &second_cmd);
    changed.args = vec!["--changed".to_string()];
    let (left, right) = tokio::join!(
        tokio::spawn({
            let manager = Arc::clone(&manager);
            let spec = changed.clone();
            let cfg = cfg.clone();
            async move { manager.reconcile(vec![spec], cfg).await }
        }),
        tokio::spawn({
            let manager = Arc::clone(&manager);
            let spec = changed;
            async move { manager.reconcile(vec![spec], cfg).await }
        }),
    );
    let mut reports = [left.unwrap(), right.unwrap()];
    reports.sort_by_key(|r| std::cmp::Reverse(r.restarted.len()));
    assert_eq!(reports[0].restarted, vec!["s".to_string()]);
    assert_eq!(reports[1].unchanged, vec!["s".to_string()]);
    assert!(
        reports[1].restarted.is_empty() && reports[1].started.is_empty(),
        "the second reconcile must observe the slot installed by the first: {reports:?}"
    );

    assert_eq!(
        manager.slots.read().await.len(),
        1,
        "only one slot may exist"
    );
    assert_eq!(settle(&manager, "s").await.state, ServerRuntimeState::Ready);
    wait_for_tools(&registry, &["mcp__s__beta"], &["mcp__s__alpha"]).await;

    // The replacement child logs its pid as its first action; wait for the
    // write to land before counting spawns (a leaked second child would add
    // another line).
    let mut spawns = String::new();
    for _ in 0..300 {
        spawns = std::fs::read_to_string(&spawn_log).unwrap_or_default();
        if !spawns.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pids: Vec<u32> = spawns
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect();
    assert_eq!(
        pids.len(),
        1,
        "exactly one replacement child may spawn: {spawns:?}"
    );

    manager.shutdown_all().await;
    let pid = pids[0];
    for _ in 0..100 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("child {pid} outlived shutdown (leaked supervisor)");
}
