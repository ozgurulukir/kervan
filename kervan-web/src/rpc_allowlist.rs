//! Fail-closed allowlist for the browser→daemon `rpc` passthrough action.
//!
//! Ported from `gateways/web/src/rpcAllowlist.ts`. The passthrough used to
//! forward ANY method string to the daemon, which let a page (or a payload that
//! XSSed one) mutate global config, trust state and permissions in one call.
//! Every non-durable method the frontend sends is enumerated here; anything
//! else is rejected before it reaches the daemon. Durable-state mutators and
//! the spec family stay bridge-only (reachable through the `submit` slash
//! command), so this allowlist bounds the `rpc` action only — defence in depth
//! against a rendering regression, not a boundary against a compromised origin.

/// Every method the browser is allowed to reach through `rpc`.
pub const RPC_ALLOWED_METHODS: &[&str] = &[
    // Session / tab plumbing
    "session.tokens",
    "talkTail",
    "searchHistory",
    "projectsList",
    "sessionsList",
    // Model panel
    "config.model",
    "switchModel",
    // Tools
    "toolHealth",
    // Memory / cron (list view only)
    "memoryList",
    "cronList",
    // MCP panel
    "listMcpServers",
    "mcpRefresh",
    // Tasks panel
    "taskList",
    "taskStop",
    // Graph & DAG panel
    "teamList",
    "catalogWhy",
    "catalogHistory",
];

/// True only for an exact string match against the allowlist.
pub fn is_rpc_method_allowed(method: &str) -> bool {
    RPC_ALLOWED_METHODS.contains(&method)
}

#[cfg(test)]
#[path = "rpc_allowlist_tests.rs"]
mod tests;
