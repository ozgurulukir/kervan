//! Live MCP config reconciliation on `config.reload` (#1333).
//!
//! The daemon discovers MCP servers once at boot (`main.rs`). This module
//! diffs a freshly discovered server set against the live slots so a reload
//! applies adds, edits and removals without a daemon restart:
//!
//! - new spec → new slot + supervisor (its tools publish when it becomes Ready)
//! - changed spec (or changed launch knobs) → old slot stopped, new slot built
//! - removed spec (or `mcp_enabled = false`, where discovery yields nothing) →
//!   slot stopped, child closed, its tool bucket withdrawn, name claims released
//! - identical spec → untouched (no reconnect, no tool churn)
//! - spec that can never spawn (disabled / unsupported transport / missing
//!   command or url) → installed as a `Skipped` slot (visible in
//!   `listMcpServers`, exactly like boot) and, unless it is merely disabled,
//!   reported in [`ReconcileReport::non_reloadable_ignored`] so the reload
//!   response never claims a clean success for a spec that cannot apply.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::discovery::mcp_config::McpServerInfo;

use super::launch::{skip_reason, spawn_slot};
use super::manager::{ConnectionManager, McpLaunchConfig, ServerRuntimeState, ServerSlot};

/// What one [`ConnectionManager::reconcile`] call did (#1333). Names only —
/// never `env`/`headers` values, which are secrets.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReconcileReport {
    /// New specs that now have a connecting slot.
    pub started: Vec<String>,
    /// Specs whose definition or launch knobs changed; slot rebuilt.
    pub restarted: Vec<String>,
    /// Slots removed (spec gone, or `mcp_enabled = false`).
    pub stopped: Vec<String>,
    /// Specs identical to the live slot; nothing touched.
    pub unchanged: Vec<String>,
    /// Specs installed as `Skipped` (disabled or invalid) on this pass.
    pub skipped: Vec<String>,
    /// Invalid specs that cannot be applied live, phrased for the
    /// `non_reloadable_ignored` list of the `config.reload` response.
    pub non_reloadable_ignored: Vec<String>,
}

impl ConnectionManager {
    /// Reconcile the live MCP runtime with `servers` (the freshly discovered,
    /// scope-filtered set) and `cfg` (launch knobs). Idempotent: a reload with
    /// no config change reports every slot `unchanged` and touches nothing.
    pub async fn reconcile(
        self: &Arc<Self>,
        servers: Vec<McpServerInfo>,
        cfg: McpLaunchConfig,
    ) -> ReconcileReport {
        // Serialize concurrent `config.reload` RPCs (and recovery reloads) so
        // only one caller can snapshot and replace a slot at a time; otherwise
        // the loser overwrites the winner's slot in the map without stopping
        // its supervisor or stdio child (#1333).
        let _guard = self.reconcile_lock.lock().await;

        // Defensive dedupe by name: discovery already dedupes first-wins by
        // lowercased name, so no duplicates reach reconcile; if any do, keep
        // the last entry deterministically rather than inserting twice.
        let mut incoming: BTreeMap<String, McpServerInfo> = BTreeMap::new();
        for spec in servers {
            incoming.insert(spec.name.clone(), spec);
        }

        let mut report = ReconcileReport::default();
        let existing: Vec<(String, Arc<ServerSlot>)> = {
            let slots = self.slots.read().await;
            slots
                .iter()
                .map(|(name, slot)| (name.clone(), Arc::clone(slot)))
                .collect()
        };

        for (name, slot) in existing {
            let Some(spec) = incoming.remove(&name) else {
                self.stop_slot(&slot).await;
                self.slots.write().await.remove(&name);
                report.stopped.push(name);
                continue;
            };
            if spec_equivalent(&spec, &slot.spec) && cfg == slot.cfg {
                report.unchanged.push(name);
                continue;
            }
            self.stop_slot(&slot).await;
            self.install_slot(&mut report, &name, spec, &cfg, true)
                .await;
        }

        for (name, spec) in incoming {
            self.install_slot(&mut report, &name, spec, &cfg, false)
                .await;
        }
        report
    }

    /// Install one freshly built slot, recording it in `report` as
    /// `restarted` (there was a previous slot) or `started`, or as `skipped`
    /// plus a `non_reloadable_ignored` entry when the spec can never spawn.
    async fn install_slot(
        self: &Arc<Self>,
        report: &mut ReconcileReport,
        name: &str,
        spec: McpServerInfo,
        cfg: &McpLaunchConfig,
        replaced: bool,
    ) {
        if let Some(reason) = skip_reason(&spec) {
            if reason != "disabled" {
                report
                    .non_reloadable_ignored
                    .push(format!("mcp server '{name}' ({reason})"));
            }
            report.skipped.push(name.to_string());
        } else if replaced {
            report.restarted.push(name.to_string());
        } else {
            report.started.push(name.to_string());
        }
        let slot = spawn_slot(self, spec, cfg);
        self.slots.write().await.insert(name.to_string(), slot);
    }

    /// Tear one slot down: tell its supervisor to stop (it closes its client
    /// and exits rather than reconnecting), close the child, withdraw the tool
    /// bucket from the live registry, and release the name claims (#1333).
    /// The supervisor is never aborted mid-connect — a dropped half-built
    /// client would leak its child process.
    async fn stop_slot(&self, slot: &Arc<ServerSlot>) {
        // Under the slot lock: flip `stopped` (so `republish_server`, which
        // holds the same lock across its check + registry write, cannot land
        // after the withdrawal below), wake the supervisor, and leave `Ready`
        // as the client is detached — a Ready slot with `client == None` would
        // panic in `call_tool_cancellable`.
        let client = {
            let mut g = slot.lock_inner();
            slot.stopped
                .store(true, std::sync::atomic::Ordering::SeqCst);
            slot.stop_tx.send_replace(true);
            if g.state == ServerRuntimeState::Ready {
                g.state = ServerRuntimeState::Disconnected;
                g.reason = Some("stopped by config reload".to_string());
            }
            g.client.take()
        };
        if let Some(client) = client {
            client.shutdown().await;
        }
        let _g = slot.lock_inner();
        let registry = self.lock_registry().clone();
        if let Some(registry) = registry {
            registry.remove_server_tools(&slot.spec.name);
        }
        self.release_claims(&slot.spec.name);
    }
}

/// Whether two specs are the same server definition. Compares `env` and
/// `headers` in memory only — those values are secrets and are never logged
/// or serialized (#1333).
pub(super) fn spec_equivalent(a: &McpServerInfo, b: &McpServerInfo) -> bool {
    a.name == b.name
        && a.command == b.command
        && a.args == b.args
        && a.server_type == b.server_type
        && a.url == b.url
        && a.disabled == b.disabled
        && a.source == b.source
        && a.config_path == b.config_path
        && a.project_scope == b.project_scope
        && a.env == b.env
        && a.headers == b.headers
}

#[cfg(all(test, unix))]
#[path = "reconcile_tests.rs"]
mod reconcile_tests;
