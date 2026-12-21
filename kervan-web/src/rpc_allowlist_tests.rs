//! Tests for the `rpc` passthrough allowlist.

use super::{is_rpc_method_allowed, RPC_ALLOWED_METHODS};

#[test]
fn allows_every_method_the_frontend_sends() {
    let used = [
        "session.tokens",
        "talkTail",
        "searchHistory",
        "projectsList",
        "sessionsList",
        "config.model",
        "switchModel",
        "toolHealth",
        "memoryList",
        "cronList",
        "listMcpServers",
        "mcpRefresh",
        "taskList",
        "taskStop",
        "teamList",
        "catalogWhy",
        "catalogHistory",
    ];
    for method in used {
        assert!(is_rpc_method_allowed(method), "{method}");
    }
}

#[test]
fn rejects_daemon_mutation_trust_and_config_surface() {
    for method in [
        "teamGet",
        "config.set",
        "config.reload",
        "config.show",
        "trust.add",
        "trust.revoke",
        "trust.list",
        "permissionResponse",
        "submitMessage",
        "compact",
        "abort",
        "mailboxList",
        "",
    ] {
        assert!(!is_rpc_method_allowed(method), "{method}");
    }
}

#[test]
fn durable_state_mutators_are_unreachable() {
    for method in [
        "cronAdd",
        "cronToggle",
        "cronRemove",
        "taskCreate",
        "specRun",
        "specList",
        "specNew",
        "specShow",
        "specStatus",
        "specEdit",
        "gitCommit",
        "memoryAdd",
        "memoryDelete",
        "projectsNew",
    ] {
        assert!(!is_rpc_method_allowed(method), "{method}");
    }
}

#[test]
fn entries_are_unique_and_non_empty() {
    assert!(!RPC_ALLOWED_METHODS.is_empty());
    assert!(RPC_ALLOWED_METHODS.iter().all(|m| !m.is_empty()));
    let mut unique = RPC_ALLOWED_METHODS.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), RPC_ALLOWED_METHODS.len());
}
