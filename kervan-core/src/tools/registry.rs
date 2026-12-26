//! Live engine tool catalog.
//!
//! Canonical order of every snapshot: builtin head (fixed at boot) → MCP
//! buckets (one per server, servers in sorted-name order) → pinned tail
//! (AgentTool, then ToolSearchTool). Consumers snapshot at their unit of
//! work — per query for the long-lived session engine, per construction for
//! sub-agents/tasks/teams/cron — so a mid-flight catalog refresh never
//! splits a query's tool array (prompt-cache prefix); it is observed at the
//! next snapshot. Each refresh costs one full-price prefix re-read per
//! session that adopts it.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::trait_def::tool_names_equivalent;
use super::Tool;

fn is_tool_excluded(tool: &dyn Tool, excluded: &[&str]) -> bool {
    excluded.iter().any(|&ex| {
        tool_names_equivalent(tool.name(), ex)
            || tool
                .aliases()
                .iter()
                .any(|alias| tool_names_equivalent(alias, ex))
    })
}

pub type ToolRegistryHandle = Arc<ToolRegistry>;

/// Where a long-lived component gets its tool list: a boot-frozen Vec or the
/// live registry. `.resolve()` at the component's unit of work (per task, per
/// team, per job) makes registry refreshes visible without restarts.
#[derive(Clone)]
pub enum ToolSource {
    Static(Vec<Arc<dyn Tool>>),
    Registry(ToolRegistryHandle),
}

impl ToolSource {
    pub fn resolve(&self) -> Vec<Arc<dyn Tool>> {
        match self {
            ToolSource::Static(tools) => tools.iter().filter(|t| t.is_enabled()).cloned().collect(),
            ToolSource::Registry(registry) => registry.snapshot(),
        }
    }

    /// Resolve excluding named tools (the AgentTool/ToolSearchTool
    /// self-exclusion dance).
    pub fn resolve_without(&self, names: &[&str]) -> Vec<Arc<dyn Tool>> {
        match self {
            ToolSource::Static(tools) => tools
                .iter()
                .filter(|t| t.is_enabled() && !is_tool_excluded(t.as_ref(), names))
                .cloned()
                .collect(),
            ToolSource::Registry(registry) => registry.snapshot_without(names),
        }
    }
}

pub struct ToolRegistry {
    /// Builtins, frozen at boot.
    head: Vec<Arc<dyn Tool>>,
    /// Pinned tail tools, installed once before the first snapshot.
    tail: std::sync::Mutex<Option<Vec<Arc<dyn Tool>>>>,
    /// One bucket per MCP server, keyed by server name (BTreeMap → sorted,
    /// deterministic snapshot order).
    buckets: std::sync::Mutex<BTreeMap<String, Vec<Arc<dyn Tool>>>>,
}

impl ToolRegistry {
    /// Create a registry over the builtin head.
    pub fn new(head: Vec<Arc<dyn Tool>>) -> ToolRegistryHandle {
        Arc::new(Self {
            head,
            tail: std::sync::Mutex::new(None),
            buckets: std::sync::Mutex::new(BTreeMap::new()),
        })
    }

    /// Install the pinned tail (AgentTool, ToolSearchTool). Called ONCE,
    /// before any snapshot is taken (boot is single-threaded).
    pub fn install_tail(&self, tail: Vec<Arc<dyn Tool>>) {
        let mut slot = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            slot.is_none(),
            "ToolRegistry tail installed twice (boot-order contract)"
        );
        *slot = Some(tail);
    }

    /// Atomically replace one server's tool bucket and republish.
    pub fn replace_server_tools(&self, server: &str, tools: Vec<Arc<dyn Tool>>) {
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.to_string(), tools);
    }

    /// Withdraw one server's whole bucket (#1333): a config reload removed,
    /// disabled or restarted the server, so its tools must leave the live
    /// catalog — and not linger as an empty bucket key.
    pub fn remove_server_tools(&self, server: &str) {
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(server);
    }

    /// Full catalog: head + buckets + tail (excluding disabled tools).
    pub fn snapshot(&self) -> Vec<Arc<dyn Tool>> {
        let mut out: Vec<Arc<dyn Tool>> = self
            .head
            .iter()
            .filter(|t| t.is_enabled())
            .cloned()
            .collect();
        for bucket in self
            .buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            out.extend(bucket.iter().filter(|t| t.is_enabled()).cloned());
        }
        if let Some(tail) = self.tail.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            out.extend(tail.iter().filter(|t| t.is_enabled()).cloned());
        }
        out
    }

    /// Snapshot excluding the named tools (case-insensitive, alias-aware).
    /// AgentTool's sub-agent catalog excludes both tail tools; ToolSearchTool
    /// excludes only itself (the clone-before-push dance this replaces).
    pub fn snapshot_without(&self, names: &[&str]) -> Vec<Arc<dyn Tool>> {
        self.snapshot()
            .into_iter()
            .filter(|t| !is_tool_excluded(t.as_ref(), names))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.snapshot().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
