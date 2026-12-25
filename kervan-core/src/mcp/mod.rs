//! MCP (Model Context Protocol) client support.
//!
//! The daemon spawns configured stdio MCP servers at boot, fetches their tool
//! catalogs, and registers each remote tool as a first-class engine tool.
//! The catalog is LIVE (#1333): reconnects, `notifications/tools/list_changed`,
//! `mcpRefresh`, and the live reconcile a `config reload` runs
//! ([`ConnectionManager::reconcile`]) can each add, replace or withdraw a
//! server's bridge bucket in the engine ToolRegistry.

mod bridge;
pub mod client;
pub(crate) mod demux;
mod http;
mod http_guard;
mod launch;
pub mod manager;
mod reconcile;
mod sse;
mod transport;
mod types;

pub use client::McpError;
pub use manager::{
    ConnectionManager, McpCallError, McpLaunchConfig, ServerRuntimeState, ServerStatus,
};
pub use reconcile::ReconcileReport;
pub use types::CallToolOutcome;

/// Discover the MCP servers the daemon should run for `cwd`, with the boot
/// scope filter applied: `mcp_enabled = false` yields nothing (so a reload
/// that flips it off stops every slot), and project-scope entries are dropped
/// unless `mcp_allow_project_scope` is set or the workspace is trusted (#458).
/// Shared by daemon boot and the `config reload` reconcile (#1333) so both
/// read the same set.
pub async fn discover_scoped_servers(
    cwd: &std::path::Path,
    config: &crate::config::KervanConfig,
) -> Vec<crate::discovery::mcp_config::McpServerInfo> {
    if !config.mcp_enabled {
        return Vec::new();
    }
    let mut servers = crate::discovery::mcp_config::discover_mcp_servers(cwd).await;
    let workspace_trusted = matches!(
        crate::engine::trust::lookup(&config.trust_gate.trusted_workspaces, cwd),
        crate::engine::trust::TrustDecision::Trusted { .. },
    );
    let allow_project = config.mcp_allow_project_scope || workspace_trusted;
    if !allow_project {
        let gated: Vec<_> = servers
            .iter()
            .filter(|s| s.project_scope && !s.disabled)
            .collect();
        for s in &gated {
            crate::log_lifecycle!(warn, "[mcp] NOT starting project-scope server '{}' from {} — untrusted workspace (#458). Run `kervan trust add` or set mcp_allow_project_scope=true in global config.", s.name, s.config_path);
        }
        if !gated.is_empty() {
            crate::log_lifecycle!(
                info,
                "[mcp] {} project-scope server(s) withheld; user-scope servers start normally.",
                gated.len()
            );
        }
    }
    servers.retain(|s| allow_project || !s.project_scope);
    servers
}

/// Protocol version for the Streamable HTTP transport (the revision that
/// introduced it). stdio and legacy SSE keep [`MCP_PROTOCOL_VERSION`].
pub const MCP_PROTOCOL_VERSION_HTTP: &str = "2025-03-26";

/// Protocol version advertised in the initialize handshake.
///
/// The original stable protocol revision: every conforming server must accept
/// it, while many reject unknown newer revisions, so we never send a newer
/// string. The server's response version is logged, never validated —
/// incompatibilities surface as failed requests, not boot failures.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Client identifier sent in the initialize handshake.
pub const MCP_CLIENT_NAME: &str = "kervan-core";

/// Reconnect backoff bounds (bounded exponential: 1s, 2s, 4s, ... capped).
pub const MCP_BACKOFF_INITIAL_MS: u64 = 1_000;
pub const MCP_BACKOFF_MAX_MS: u64 = 60_000;

/// Hard cap on tools/list pagination pages: a server that always returns
/// `nextCursor` must not loop forever.
pub const MCP_MAX_LIST_PAGES: usize = 100;

/// Registry prefix for MCP tools: `mcp__<server>__<tool>`.
pub const MCP_TOOL_PREFIX: &str = "mcp__";

/// Map a server/tool name to a registry-safe segment: only
/// `[A-Za-z0-9_-]` survive; anything else (including the `__` separator
/// characters) becomes `_`. Empty input yields the fallback so the composite
/// name is never malformed.
pub(crate) fn sanitize_segment(raw: &str, fallback: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

/// Registry name for a remote tool: `mcp__<server>__<tool>` with both
/// segments sanitized.
pub(crate) fn composite_tool_name(server: &str, tool: &str) -> String {
    format!(
        "{}{}__{}",
        MCP_TOOL_PREFIX,
        sanitize_segment(server, "server"),
        sanitize_segment(tool, "tool")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_safe_characters() {
        assert_eq!(sanitize_segment("fs", "x"), "fs");
        assert_eq!(sanitize_segment("my-server_1", "x"), "my-server_1");
    }

    #[test]
    fn sanitize_replaces_unsafe_characters() {
        assert_eq!(sanitize_segment("my server", "x"), "my_server");
        assert_eq!(sanitize_segment("do.thing/2", "x"), "do_thing_2");
        assert_eq!(sanitize_segment("工具", "x"), "__");
    }

    #[test]
    fn sanitize_empty_falls_back() {
        assert_eq!(sanitize_segment("", "server"), "server");
        // Non-empty input is always sanitized in place, never replaced.
        assert_eq!(sanitize_segment("///", "tool"), "___");
    }

    #[test]
    fn composite_name_assembles_and_sanitizes() {
        assert_eq!(composite_tool_name("fs", "read_file"), "mcp__fs__read_file");
        assert_eq!(
            composite_tool_name("my server", "do.thing"),
            "mcp__my_server__do_thing"
        );
    }
}
