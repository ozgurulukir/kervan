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
mod tests {
    use super::*;
    use crate::tools::trait_def::{JsonSchema, ProgressSender, ToolContext, ToolError, ToolResult};
    use serde_json::{json, Value};

    struct Fake {
        name: &'static str,
        aliases: Vec<&'static str>,
        enabled: bool,
    }

    #[async_trait::async_trait]
    impl Tool for Fake {
        fn name(&self) -> &str {
            self.name
        }
        fn aliases(&self) -> Vec<&str> {
            self.aliases.clone()
        }
        fn is_enabled(&self) -> bool {
            self.enabled
        }
        fn input_schema(&self) -> JsonSchema {
            JsonSchema {
                schema_type: "object".into(),
                properties: None,
                required: None,
                description: None,
            }
        }
        fn prompt(&self) -> String {
            format!("tool {}", self.name)
        }
        async fn call(
            &self,
            _input: Value,
            _context: &ToolContext,
            _progress: &dyn ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            Ok(ToolResult {
                data: json!({}),
                is_error: false,
            })
        }
    }

    fn tool(name: &'static str) -> Arc<dyn Tool> {
        Arc::new(Fake {
            name,
            aliases: vec![],
            enabled: true,
        })
    }

    fn tool_with_aliases(name: &'static str, aliases: Vec<&'static str>) -> Arc<dyn Tool> {
        Arc::new(Fake {
            name,
            aliases,
            enabled: true,
        })
    }

    fn disabled_tool(name: &'static str) -> Arc<dyn Tool> {
        Arc::new(Fake {
            name,
            aliases: vec![],
            enabled: false,
        })
    }

    #[test]
    fn canonical_order_head_buckets_tail() {
        let registry = ToolRegistry::new(vec![tool("A"), tool("B")]);
        registry.install_tail(vec![tool("ZAgent"), tool("ZSearch")]);

        registry.replace_server_tools("srv-b", vec![tool("mcp__srv-b__x")]);
        registry.replace_server_tools("srv-a", vec![tool("mcp__srv-a__y")]);

        let snapshot = registry.snapshot();
        let names: Vec<&str> = snapshot.iter().map(|t| t.name()).collect();
        // Buckets sort by server name; tail comes last.
        assert_eq!(
            names,
            vec![
                "A",
                "B",
                "mcp__srv-a__y",
                "mcp__srv-b__x",
                "ZAgent",
                "ZSearch"
            ]
        );
    }

    #[test]
    fn snapshot_without_excludes_named_tools() {
        let registry = ToolRegistry::new(vec![tool("A")]);
        registry.install_tail(vec![tool("TeamTool"), tool("ToolSearchTool")]);
        let agent_snapshot = registry.snapshot_without(&["TeamTool", "ToolSearchTool"]);
        let agent_view: Vec<&str> = agent_snapshot.iter().map(|t| t.name()).collect();

        assert_eq!(agent_view, vec!["A"]);
        let search_snapshot = registry.snapshot_without(&["ToolSearchTool"]);
        let search_view: Vec<&str> = search_snapshot.iter().map(|t| t.name()).collect();
        assert_eq!(search_view, vec!["A", "TeamTool"]);
    }

    #[test]
    fn replace_and_remove_are_visible_on_next_snapshot() {
        let registry = ToolRegistry::new(vec![]);
        registry.replace_server_tools("srv", vec![tool("old")]);
        assert_eq!(registry.snapshot()[0].name(), "old");
        registry.replace_server_tools("srv", vec![tool("new")]);
        assert_eq!(registry.snapshot()[0].name(), "new");
    }

    #[test]
    fn empty_registry_is_empty() {
        let registry = ToolRegistry::new(vec![]);
        assert!(registry.is_empty());
    }

    #[test]
    fn disabled_tools_are_excluded_from_snapshot_and_resolve() {
        let registry = ToolRegistry::new(vec![tool("Live"), disabled_tool("OffHead")]);
        registry.replace_server_tools("srv", vec![disabled_tool("OffMcp"), tool("LiveMcp")]);
        registry.install_tail(vec![disabled_tool("OffTail"), tool("LiveTail")]);

        let snapshot = registry.snapshot();
        let snap: Vec<&str> = snapshot.iter().map(|t| t.name()).collect();
        assert_eq!(snap, vec!["Live", "LiveMcp", "LiveTail"]);

        let static_source = ToolSource::Static(vec![tool("A"), disabled_tool("B")]);
        let resolved_tools = static_source.resolve();
        let resolved: Vec<&str> = resolved_tools.iter().map(|t| t.name()).collect();
        assert_eq!(resolved, vec!["A"]);
        let resolved_without_tools = static_source.resolve_without(&[]);
        let resolved_without: Vec<&str> = resolved_without_tools.iter().map(|t| t.name()).collect();
        assert_eq!(resolved_without, vec!["A"]);
    }

    #[test]
    fn snapshot_without_and_resolve_without_are_case_insensitive_and_alias_aware() {
        let t_agent = tool_with_aliases("AgentTool", vec!["sub_agent", "delegate"]);
        let t_search = tool_with_aliases("ToolSearchTool", vec!["search_tools"]);
        let t_keep = tool("KeepMe");

        let registry = ToolRegistry::new(vec![t_keep.clone()]);
        registry.install_tail(vec![t_agent.clone(), t_search.clone()]);

        // Exclude by lowercase primary name and by mixed-case alias
        let snap = registry.snapshot_without(&["agenttool", "SEARCH_TOOLS"]);
        let names: Vec<&str> = snap.iter().map(|t| t.name()).collect();
        assert_eq!(names, vec!["KeepMe"]);

        let static_source = ToolSource::Static(vec![t_keep, t_agent, t_search]);
        let resolved = static_source.resolve_without(&["DELEGATE", "toolsearchtool"]);
        let names: Vec<&str> = resolved.iter().map(|t| t.name()).collect();
        assert_eq!(names, vec!["KeepMe"]);
    }
}
