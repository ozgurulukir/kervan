use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

use super::protocol::JsonRpcRequest;

/// Errors that can occur during request routing
#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("Unknown method: {0}")]
    UnknownMethod(String),
    // The detail is kept for the daemon log only. `Display` is what reaches the
    // peer, and it deliberately omits the text: serde's message names internal
    // Rust types and field names (#457 finding 3).
    #[error("Invalid params")]
    InvalidParams(String),
}

/// Client → Server RPC methods
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "method", content = "params")]
pub enum ClientMethod {
    #[serde(rename = "initialize")]
    Initialize {
        cwd: PathBuf,
        model: Option<String>,
        #[serde(default)]
        settings: Value,
        #[serde(default)]
        protocol_version: Option<String>,
        #[serde(default)]
        resume_session_id: Option<String>,
        #[serde(default)]
        shared_session_id: Option<String>,
    },
    #[serde(rename = "submitMessage")]
    SubmitMessage {
        prompt: Value,
        uuid: Option<String>,
        #[serde(default)]
        attachments: Option<Vec<Value>>,
    },
    #[serde(rename = "permissionResponse")]
    PermissionResponse {
        tool_use_id: String,
        decision: String,
        rule: Option<String>,
    },
    #[serde(rename = "abort")]
    Abort,
    #[serde(rename = "updateSettings")]
    UpdateSettings { settings: Value },
    #[serde(rename = "shutdown")]
    Shutdown,
    #[serde(rename = "listTools")]
    ListTools,
    #[serde(rename = "listMcpServers")]
    ListMcpServers,
    #[serde(rename = "mcpRefresh")]
    McpRefresh {
        /// Refresh one server; None = every configured server.
        #[serde(default)]
        server: Option<String>,
    },
    #[serde(rename = "listSkills")]
    ListSkills,
    #[serde(rename = "listPlugins")]
    ListPlugins,
    #[serde(rename = "compact")]
    Compact,
    #[serde(rename = "clearSession")]
    ClearSession,
    #[serde(rename = "switchModel")]
    SwitchModel { model: String },
    #[serde(rename = "gitDiff")]
    GitDiff,
    #[serde(rename = "gitCommit")]
    GitCommit { message: String },
    #[serde(rename = "gitStatus")]
    GitStatus,
    #[serde(rename = "taskCreate")]
    TaskCreate { description: String, prompt: String },
    #[serde(rename = "taskList")]
    TaskList,
    #[serde(rename = "taskStatus")]
    TaskStatus { task_id: String },
    #[serde(rename = "taskStop")]
    TaskStop { task_id: String },
    #[serde(rename = "memoryList")]
    MemoryList,
    #[serde(rename = "memoryAdd")]
    MemoryAdd {
        content: String,
        #[serde(default = "default_category")]
        category: String,
    },
    #[serde(rename = "memoryDelete")]
    MemoryDelete { id: String },
    #[serde(rename = "memoryClear")]
    MemoryClear,
    #[serde(rename = "memoryStats")]
    MemoryStats,
    #[serde(rename = "memoryArchive")]
    MemoryArchive { id: String },
    #[serde(rename = "memoryRestore")]
    MemoryRestore { id: String },
    #[serde(rename = "memoryArchiveList")]
    MemoryArchiveList,
    #[serde(rename = "memoryCleanup")]
    MemoryCleanup,
    #[serde(rename = "cronAdd")]
    CronAdd {
        name: String,
        prompt: String,
        schedule: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    #[serde(rename = "cronRemove")]
    CronRemove { id: String },
    #[serde(rename = "cronToggle")]
    CronToggle { id: String },
    #[serde(rename = "cronList")]
    CronList,
    #[serde(rename = "wakeAdd")]
    WakeAdd {
        name: String,
        event_pattern: String,
        prompt: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        min_interval_secs: Option<u64>,
        #[serde(default)]
        dedup_window_secs: Option<u64>,
        #[serde(default)]
        quiet_hours: Option<String>,
    },
    #[serde(rename = "wakeRemove")]
    WakeRemove { id: String },
    #[serde(rename = "wakeToggle")]
    WakeToggle { id: String },
    #[serde(rename = "wakeList")]
    WakeList,
    #[serde(rename = "wakeStatus")]
    WakeStatus,
    #[serde(rename = "projectsList")]
    ProjectsList,
    #[serde(rename = "projectsSwitch")]
    ProjectsSwitch { id_prefix: String },
    #[serde(rename = "projectsStatus")]
    ProjectsStatus { id_prefix: String },
    #[serde(rename = "projectsNew")]
    ProjectsNew {
        cwd: String,
        #[serde(default)]
        description: Option<String>,
    },
    #[serde(rename = "projectsUpdateDesc")]
    ProjectsUpdateDesc {
        id_prefix: String,
        description: String,
    },
    #[serde(rename = "talkTail")]
    TalkTail {
        #[serde(default = "default_tail_count")]
        count: usize,
    },
    #[serde(rename = "searchHistory")]
    SearchHistory {
        query: String,
        #[serde(default = "default_tail_count")]
        max_results: usize,
    },
    #[serde(rename = "docUpload")]
    DocUpload { file_path: String },
    #[serde(rename = "export")]
    Export {
        #[serde(default)]
        output_path: Option<String>,
    },
    #[serde(rename = "specNew")]
    SpecNew {
        feature_name: String,
        #[serde(default)]
        workflow: Option<String>,
        #[serde(default)]
        spec_type: Option<String>,
    },
    #[serde(rename = "specList")]
    SpecList,
    #[serde(rename = "specShow")]
    SpecShow { feature_name: String },
    #[serde(rename = "specStatus")]
    SpecStatus { feature_name: String },
    #[serde(rename = "specRun")]
    SpecRun {
        feature_name: String,
        #[serde(default)]
        task_id: Option<String>,
    },
    #[serde(rename = "specEdit")]
    SpecEdit { feature_name: String, phase: String },

    // ── Team Management RPC ──
    #[serde(rename = "teamSpawn")]
    TeamSpawn {
        /// Number of parallel agents to create (for parallel mode).
        #[serde(default)]
        count: Option<usize>,
        /// Execution mode: "parallel", "sequence", or "dag".
        mode: String,
        /// The task prompt for the team.
        task: String,
        /// Optional team policy for budget and permissions.
        #[serde(default)]
        policy: Option<Value>,
        /// Optional target project name, prefix, or path for isolated workspace execution.
        #[serde(default)]
        project: Option<String>,
    },
    #[serde(rename = "teamList")]
    TeamList,
    #[serde(rename = "teamStatus")]
    TeamStatus { team_id: String },
    #[serde(rename = "teamResults")]
    TeamResults { team_id: String },
    #[serde(rename = "teamAbort")]
    TeamAbort { team_id: String },
    #[serde(rename = "teamExecute")]
    TeamExecute { team_id: String },
    #[serde(rename = "teamSpawnAndRun")]
    TeamSpawnAndRun {
        #[serde(default)]
        count: Option<usize>,
        mode: String,
        task: String,
        #[serde(default)]
        policy: Option<Value>,
        #[serde(default)]
        step_by_step: bool,
        #[serde(default)]
        team: Option<Value>,
        #[serde(default)]
        project: Option<String>,
    },
    #[serde(rename = "teamPause")]
    TeamPause { team_id: String },
    #[serde(rename = "teamResume")]
    TeamResume {
        team_id: String,
        #[serde(default)]
        injected_state: Option<HashMap<String, Value>>,
    },
    #[serde(rename = "teamInjectState")]
    TeamInjectState {
        team_id: String,
        state: HashMap<String, Value>,
    },
    #[serde(rename = "teamSubscribe")]
    TeamSubscribe { team_id: String },

    // ── Template Engine RPC ──
    #[serde(rename = "templateList")]
    TemplateList,
    #[serde(rename = "templateCreate")]
    TemplateCreate { json: String },
    #[serde(rename = "templateDelete")]
    TemplateDelete { name: String },
    #[serde(rename = "templateExport")]
    TemplateExport { name: String },
    #[serde(rename = "templateImport")]
    TemplateImport { url: String },

    // ── Git Integration RPC ──
    #[serde(rename = "gitPrCreate")]
    GitPrCreate {
        title: String,
        body: String,
        base: String,
        head: String,
    },
    #[serde(rename = "gitPrList")]
    GitPrList,
    #[serde(rename = "gitBranchList")]
    GitBranchList,
    #[serde(rename = "gitConflictCheck")]
    GitConflictCheck,

    // ── Model Router RPC ──
    #[serde(rename = "modelList")]
    ModelList,
    #[serde(rename = "modelRoute")]
    ModelRoute { task: String },
    #[serde(rename = "modelBudget")]
    ModelBudget,

    // ── Telemetry RPC ──
    #[serde(rename = "telemetryStats")]
    TelemetryStats,
    #[serde(rename = "telemetryTrends")]
    TelemetryTrends { days: u32 },
    #[serde(rename = "telemetryExport")]
    TelemetryExport { format: String },
    #[serde(rename = "telemetry.setEnabled")]
    TelemetrySetEnabled { enabled: bool },

    // ── Permission Gate RPC ──
    #[serde(rename = "permissionStatus")]
    PermissionStatus,
    #[serde(rename = "permissionGrant")]
    PermissionGrant {
        tool: String,
        action: String,
        target: String,
        permanent: bool,
    },
    #[serde(rename = "permissionRevoke")]
    PermissionRevoke {
        tool: String,
        action: String,
        target: String,
    },

    // ── Permission Manager RPC (rule-based) ──
    #[serde(rename = "permissions.info")]
    PermissionsInfo,
    #[serde(rename = "permissions.addRule")]
    PermissionsAddRule {
        category: String,
        tool_name: String,
        #[serde(default)]
        rule_content: Option<String>,
    },
    #[serde(rename = "permissions.removeRule")]
    PermissionsRemoveRule {
        category: String,
        tool_name: String,
        #[serde(default)]
        rule_content: Option<String>,
    },
    #[serde(rename = "permissions.setMode")]
    PermissionsSetMode { mode: String },
    #[serde(rename = "permissions.setAutoAllow")]
    PermissionsSetAutoAllow { channel: String, enabled: bool },
    #[serde(rename = "permissions.setAskTimeout")]
    PermissionsSetAskTimeout { seconds: u64 },
    #[serde(rename = "permissions.setPersistGrants")]
    PermissionsSetPersistGrants { enabled: bool },

    // ── Workspace Trust RPC (Phase 2) ──
    // Reachable only through an already-authenticated transport (local Unix
    // socket, token-gated web gateway). Grants always persist to the GLOBAL
    // config — repo-local config can never self-grant (see
    // `TrustGateConfig`).
    #[serde(rename = "trust.list")]
    TrustList,
    #[serde(rename = "trust.add")]
    TrustAdd {
        path: String,
        /// `"full"` or `"read-only"` (default, least privilege).
        #[serde(default)]
        scope: Option<String>,
        /// Audit label of the calling surface: `"web"` (trust card) or
        /// `"gateway"` (operator command). Never affects the decision.
        #[serde(default)]
        via: Option<String>,
    },
    #[serde(rename = "trust.revoke")]
    TrustRevoke { target: String },
    #[serde(rename = "evolution.rateTrajectory")]
    EvolutionRateTrajectory { rating: String },
    /// Aggregate view over the trajectory store (#382). Read-only.
    #[serde(rename = "evolution.stats")]
    EvolutionStats,
    /// Write the training JSONL to a caller-supplied path (#382).
    #[serde(rename = "evolution.export")]
    EvolutionExport { path: String },

    // ── Tool Health RPC ──
    #[serde(rename = "toolHealth")]
    ToolHealth,

    // ── Session Info / Token / Cost RPC (P2-2) ──
    #[serde(rename = "session.tokens")]
    SessionTokens,
    #[serde(rename = "session.cost")]
    SessionCost,
    #[serde(rename = "session.info")]
    SessionInfo,
    #[serde(rename = "config.model")]
    ConfigModel,
    #[serde(rename = "config.show")]
    ConfigShow,
    #[serde(rename = "config.reload")]
    ConfigReload,
    #[serde(rename = "config.set")]
    ConfigSet {
        key: String,
        value: Value,
        #[serde(default)]
        confirm: bool,
    },

    // ── Catalog RPC ──
    #[serde(rename = "catalogList")]
    CatalogList {
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default = "default_catalog_limit")]
        limit: usize,
    },
    #[serde(rename = "catalogGet")]
    CatalogGet { urn_or_path: String },
    #[serde(rename = "catalogQuery")]
    CatalogQuery {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        project: Option<String>,
        #[serde(default = "default_catalog_limit")]
        limit: usize,
    },
    #[serde(rename = "catalogFreshness")]
    CatalogFreshness {
        urn_or_path: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    #[serde(rename = "catalogWatch")]
    CatalogWatch {
        #[serde(default)]
        from_seq: Option<i64>,
        #[serde(default)]
        stream_prefix: Option<String>,
        #[serde(default)]
        event_types: Option<Vec<String>>,
        #[serde(default)]
        filter: Option<CatalogWatchFilterParams>,
    },
    #[serde(rename = "catalogCheckpoint")]
    CatalogCheckpoint {
        consumer: String,
        #[serde(default)]
        seq: Option<i64>,
    },
    #[serde(rename = "catalogHistory")]
    CatalogHistory {
        urn_or_path: String,
        #[serde(default)]
        at: Option<String>,
        #[serde(default = "default_catalog_limit")]
        limit: usize,
    },
    #[serde(rename = "catalogWhy")]
    CatalogWhy {
        urn_or_path: String,
        #[serde(default)]
        at: Option<String>,
    },
    #[serde(rename = "catalogFleetStatus")]
    CatalogFleetStatus {},
    #[serde(rename = "catalogSubscribe")]
    CatalogSubscribe {
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        urn_prefix: Option<String>,
        #[serde(default)]
        category: Option<String>,
    },
    #[serde(rename = "catalogUnsubscribe")]
    CatalogUnsubscribe {},
    #[serde(rename = "unifiedSearch")]
    UnifiedSearch {
        query: String,
        #[serde(default = "default_unified_search_scope")]
        scope: String,
        #[serde(default)]
        mesh_scope: Option<String>,
        #[serde(default)]
        cross_project: bool,
        #[serde(default = "default_unified_search_limit")]
        limit: usize,
    },

    // ── Distributed Fleet Mesh RPC (Plan 23A) ──
    #[serde(rename = "meshStatus", alias = "mesh.status")]
    MeshStatus,
    #[serde(rename = "meshPeers", alias = "mesh.peers")]
    MeshPeers {
        #[serde(default)]
        filter: Option<String>,
        #[serde(default)]
        tier: Option<String>,
    },
    #[serde(rename = "meshPending", alias = "mesh.pending")]
    MeshPending,
    #[serde(rename = "meshScan", alias = "mesh.scan")]
    MeshScan {
        #[serde(default)]
        probe: Option<bool>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    #[serde(rename = "meshPair", alias = "mesh.pair")]
    MeshPair { endpoint: String },
    #[serde(rename = "meshApproveConsent", alias = "mesh.approve_consent")]
    MeshApproveConsent {
        node_id: String,
        #[serde(default)]
        tier: Option<String>,
    },
    #[serde(rename = "meshRejectConsent", alias = "mesh.reject_consent")]
    MeshRejectConsent { node_id: String },
    #[serde(rename = "meshBlock", alias = "mesh.block")]
    MeshBlock { identifier: String },
    #[serde(rename = "meshUnblock", alias = "mesh.unblock")]
    MeshUnblock {
        identifier: String,
        #[serde(default)]
        tier: Option<String>,
    },
    #[serde(rename = "meshRemovePeer", alias = "mesh.remove_peer")]
    MeshRemovePeer { identifier: String },
    #[serde(rename = "meshSetTier", alias = "mesh.set_tier")]
    MeshSetTier { identifier: String, tier: String },
    #[serde(rename = "mailboxList", alias = "mailbox.list")]
    MailboxList,
    #[serde(rename = "mailboxDetail", alias = "mailbox.detail")]
    MailboxDetail { message_id: String },
    #[serde(rename = "mailboxThread", alias = "mailbox.thread")]
    MailboxThread { correlation_id: String },
    #[serde(rename = "mailboxHealth", alias = "mailbox.health")]
    MailboxHealth,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogWatchFilterParams {
    #[serde(default)]
    pub stream_prefix: Option<String>,
    #[serde(default)]
    pub event_types: Option<Vec<String>>,
}

fn default_unified_search_scope() -> String {
    "all".to_string()
}

fn default_unified_search_limit() -> usize {
    5
}

fn default_catalog_limit() -> usize {
    50
}

fn default_tail_count() -> usize {
    10
}

fn default_category() -> String {
    "fact".to_string()
}

/// Parse a JSON-RPC request into a ClientMethod
pub fn parse_client_method(request: &JsonRpcRequest) -> Result<ClientMethod, RouterError> {
    // Build a tagged representation that serde can deserialize via the
    // `#[serde(tag = "method", content = "params")]` attribute on ClientMethod.
    let tagged = serde_json::json!({
        "method": request.method,
        "params": request.params,
    });

    match serde_json::from_value::<ClientMethod>(tagged) {
        Ok(method) => Ok(method),
        Err(e) => {
            // In JSON-RPC 2.0, clients often pass `{}` (empty map) or `[]` (empty array)
            // for zero-argument methods. Since Serde unit variants expect `params: null`,
            // retry with `params: null` if params was empty.
            if request.params.is_null()
                || (request.params.is_object()
                    && request.params.as_object().is_some_and(|o| o.is_empty()))
                || (request.params.is_array()
                    && request.params.as_array().is_some_and(|a| a.is_empty()))
            {
                let tagged_null = serde_json::json!({
                    "method": request.method,
                    "params": null,
                });
                if let Ok(method) = serde_json::from_value::<ClientMethod>(tagged_null) {
                    return Ok(method);
                }
                // Struct variants with all-optional fields (e.g. MeshScan) accept
                // `params: {}` but not `params: null` — retry with an empty map.
                let tagged_empty = serde_json::json!({
                    "method": request.method,
                    "params": {},
                });
                if let Ok(method) = serde_json::from_value::<ClientMethod>(tagged_empty) {
                    return Ok(method);
                }
            }

            // Distinguish between unknown method and bad params.
            let err_msg = e.to_string();
            if err_msg.contains("unknown variant") || err_msg.contains("no variant") {
                Err(RouterError::UnknownMethod(request.method.clone()))
            } else {
                Err(RouterError::InvalidParams(err_msg))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::protocol::RequestId;
    use serde_json::json;

    /// Helper to build a JsonRpcRequest quickly
    fn make_request(method: &str, params: Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
            id: RequestId::Number(1),
        }
    }

    // --- Successful parsing tests ---

    #[test]
    fn test_parse_initialize() {
        let req = make_request(
            "initialize",
            json!({
                "cwd": "/home/user/project",
                "model": "claude-sonnet-4-20250514",
                "settings": {"verbose": true}
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::Initialize {
                cwd,
                model,
                settings,
                ..
            } => {
                assert_eq!(cwd, PathBuf::from("/home/user/project"));
                assert_eq!(model, Some("claude-sonnet-4-20250514".to_string()));
                assert_eq!(settings, json!({"verbose": true}));
            }
            _ => panic!("Expected Initialize, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_initialize_without_optional_model() {
        let req = make_request(
            "initialize",
            json!({
                "cwd": "/tmp",
                "settings": {}
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::Initialize { model, .. } => {
                assert_eq!(model, None);
            }
            _ => panic!("Expected Initialize"),
        }
    }

    #[test]
    fn test_parse_initialize_protocol_version() {
        let req = make_request(
            "initialize",
            json!({"cwd": "/tmp", "settings": {}, "protocol_version": "1"}),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::Initialize {
                protocol_version, ..
            } => assert_eq!(protocol_version.as_deref(), Some("1")),
            _ => panic!("Expected Initialize"),
        }
    }

    #[test]
    fn test_parse_submit_message_string_prompt() {
        let req = make_request(
            "submitMessage",
            json!({
                "prompt": "Hello, Claude!",
                "uuid": "abc-123"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::SubmitMessage { prompt, uuid, .. } => {
                assert_eq!(prompt, json!("Hello, Claude!"));
                assert_eq!(uuid, Some("abc-123".to_string()));
            }
            _ => panic!("Expected SubmitMessage"),
        }
    }

    #[test]
    fn test_parse_submit_message_without_uuid() {
        let req = make_request(
            "submitMessage",
            json!({
                "prompt": [{"type": "text", "text": "hi"}]
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::SubmitMessage { prompt, uuid, .. } => {
                assert!(prompt.is_array());
                assert_eq!(uuid, None);
            }
            _ => panic!("Expected SubmitMessage"),
        }
    }

    #[test]
    fn test_parse_permission_response() {
        let req = make_request(
            "permissionResponse",
            json!({
                "tool_use_id": "tu_123",
                "decision": "allow",
                "rule": "Bash(git *)"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::PermissionResponse {
                tool_use_id,
                decision,
                rule,
            } => {
                assert_eq!(tool_use_id, "tu_123");
                assert_eq!(decision, "allow");
                assert_eq!(rule, Some("Bash(git *)".to_string()));
            }
            _ => panic!("Expected PermissionResponse"),
        }
    }

    #[test]
    fn test_parse_permissions_set_auto_allow() {
        let req = make_request(
            "permissions.setAutoAllow",
            json!({"channel": "tui", "enabled": false}),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::PermissionsSetAutoAllow { channel, enabled } => {
                assert_eq!(channel, "tui");
                assert!(!enabled);
            }
            _ => panic!("Expected PermissionsSetAutoAllow"),
        }
    }

    #[test]
    fn test_parse_permissions_set_ask_timeout() {
        let req = make_request("permissions.setAskTimeout", json!({"seconds": 120}));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::PermissionsSetAskTimeout { seconds } => {
                assert_eq!(seconds, 120);
            }
            _ => panic!("Expected PermissionsSetAskTimeout"),
        }
    }

    #[test]
    fn test_parse_telemetry_set_enabled() {
        let req = make_request("telemetry.setEnabled", json!({"enabled": false}));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TelemetrySetEnabled { enabled } => {
                assert!(!enabled);
            }
            _ => panic!("Expected TelemetrySetEnabled"),
        }
    }

    #[test]
    fn test_parse_evolution_stats_and_export() {
        let req = make_request("evolution.stats", json!({}));
        let parsed = parse_client_method(&req).expect("stats parses");
        assert!(matches!(parsed, ClientMethod::EvolutionStats));

        let req = make_request("evolution.export", json!({"path": "/tmp/train.jsonl"}));
        let parsed = parse_client_method(&req).expect("export parses");
        match parsed {
            ClientMethod::EvolutionExport { path } => assert_eq!(path, "/tmp/train.jsonl"),
            _ => panic!("Expected EvolutionExport"),
        }
    }

    #[test]
    fn test_parse_evolution_rate_trajectory() {
        let req = make_request("evolution.rateTrajectory", json!({"rating": "good"}));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::EvolutionRateTrajectory { rating } => {
                assert_eq!(rating, "good");
            }
            _ => panic!("Expected EvolutionRateTrajectory"),
        }
    }

    #[test]
    fn test_parse_permissions_set_persist_grants() {
        let req = make_request("permissions.setPersistGrants", json!({"enabled": false}));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::PermissionsSetPersistGrants { enabled } => {
                assert!(!enabled);
            }
            _ => panic!("Expected PermissionsSetPersistGrants"),
        }
    }

    #[test]
    fn test_parse_permission_response_deny_no_rule() {
        let req = make_request(
            "permissionResponse",
            json!({
                "tool_use_id": "tu_456",
                "decision": "deny"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::PermissionResponse { decision, rule, .. } => {
                assert_eq!(decision, "deny");
                assert_eq!(rule, None);
            }
            _ => panic!("Expected PermissionResponse"),
        }
    }

    #[test]
    fn test_parse_abort() {
        let req = make_request("abort", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::Abort);
    }

    #[test]
    fn test_parse_update_settings() {
        let req = make_request(
            "updateSettings",
            json!({
                "settings": {"model": "claude-opus", "verbose": false}
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::UpdateSettings { settings } => {
                assert_eq!(settings, json!({"model": "claude-opus", "verbose": false}));
            }
            _ => panic!("Expected UpdateSettings"),
        }
    }

    #[test]
    fn test_parse_shutdown() {
        let req = make_request("shutdown", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::Shutdown);
    }

    // --- Error cases ---

    #[test]
    fn test_parse_unknown_method() {
        let req = make_request("nonExistentMethod", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::UnknownMethod(m) => assert_eq!(m, "nonExistentMethod"),
            _ => panic!("Expected UnknownMethod, got {:?}", err),
        }
    }

    #[test]
    fn test_parse_invalid_params_missing_required_field() {
        // initialize requires "cwd" and "settings"
        let req = make_request("initialize", json!({"model": "test"}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::InvalidParams(msg) => {
                assert!(
                    msg.contains("cwd") || msg.contains("missing field"),
                    "Error should mention missing field, got: {}",
                    msg
                );
            }
            _ => panic!("Expected InvalidParams, got {:?}", err),
        }
    }

    #[test]
    fn test_parse_invalid_params_wrong_type() {
        // cwd should be a string/path, not a number
        let req = make_request("initialize", json!({"cwd": 42, "settings": {}}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::InvalidParams(_) => {}
            _ => panic!("Expected InvalidParams, got {:?}", err),
        }
    }

    #[test]
    fn test_parse_permission_response_missing_required() {
        // Missing tool_use_id and decision
        let req = make_request("permissionResponse", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::InvalidParams(_) => {}
            _ => panic!("Expected InvalidParams, got {:?}", err),
        }
    }

    // --- RouterError display ---

    #[test]
    fn test_router_error_display() {
        let err = RouterError::UnknownMethod("foo".to_string());
        assert_eq!(err.to_string(), "Unknown method: foo");

        let err = RouterError::InvalidParams("bad field".to_string());
        assert_eq!(err.to_string(), "Invalid params");
    }

    #[test]
    fn test_invalid_params_display_does_not_leak_internals() {
        // #457 finding 3: the peer must not see serde's internal type and field
        // names, but the daemon log still needs them.
        let err = RouterError::InvalidParams("missing field `cwd` at line 1 column 12".to_string());
        assert_eq!(err.to_string(), "Invalid params");
        assert!(format!("{:?}", err).contains("cwd"));
    }

    #[test]
    fn test_method_classification_is_pinned_against_serde_wording() {
        // Classification still leans on serde's English phrasing. These two
        // assertions pin the phrasings in use, so a serde upgrade that renames
        // them fails HERE instead of silently reclassifying errors at runtime.
        let err =
            parse_client_method(&make_request("no_such_method_at_all", json!({}))).unwrap_err();
        assert!(
            matches!(&err, RouterError::UnknownMethod(_)),
            "unknown method misclassified as {:?}",
            err
        );

        let err =
            parse_client_method(&make_request("initialize", json!({"model": "test"}))).unwrap_err();
        assert!(
            matches!(&err, RouterError::InvalidParams(_)),
            "bad params misclassified as {:?}",
            err
        );
    }

    #[test]
    fn test_parse_compact() {
        let req = make_request("compact", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::Compact);
    }

    #[test]
    fn test_parse_switch_model() {
        let req = make_request("switchModel", json!({ "model": "claude-opus-4-20250514" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::SwitchModel { model } => {
                assert_eq!(model, "claude-opus-4-20250514");
            }
            _ => panic!("Expected SwitchModel, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_switch_model_missing_model() {
        let req = make_request("switchModel", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::InvalidParams(_) => {}
            _ => panic!("Expected InvalidParams, got {:?}", err),
        }
    }

    #[test]
    fn test_parse_git_diff() {
        let req = make_request("gitDiff", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::GitDiff);
    }

    #[test]
    fn test_parse_git_commit() {
        let req = make_request(
            "gitCommit",
            json!({ "message": "feat: add git integration" }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::GitCommit { message } => {
                assert_eq!(message, "feat: add git integration");
            }
            _ => panic!("Expected GitCommit, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_git_commit_missing_message() {
        let req = make_request("gitCommit", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        match err {
            RouterError::InvalidParams(_) => {}
            _ => panic!("Expected InvalidParams, got {:?}", err),
        }
    }

    #[test]
    fn test_parse_git_status() {
        let req = make_request("gitStatus", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::GitStatus);
    }

    // --- Task management RPC tests ---

    #[test]
    fn test_parse_task_create() {
        let req = make_request(
            "taskCreate",
            json!({ "description": "Refactor auth module", "prompt": "Refactor the auth module" }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TaskCreate {
                description,
                prompt,
            } => {
                assert_eq!(description, "Refactor auth module");
                assert_eq!(prompt, "Refactor the auth module");
            }
            _ => panic!("Expected TaskCreate, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_task_create_missing_fields() {
        let req = make_request("taskCreate", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        assert!(matches!(err, RouterError::InvalidParams(_)));
    }

    #[test]
    fn test_parse_task_list() {
        let req = make_request("taskList", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::TaskList);
    }

    #[test]
    fn test_parse_task_status() {
        let req = make_request("taskStatus", json!({ "task_id": "abc12345" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TaskStatus { task_id } => {
                assert_eq!(task_id, "abc12345");
            }
            _ => panic!("Expected TaskStatus, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_task_stop() {
        let req = make_request("taskStop", json!({ "task_id": "abc12345" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TaskStop { task_id } => {
                assert_eq!(task_id, "abc12345");
            }
            _ => panic!("Expected TaskStop, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_doc_upload() {
        let req = make_request("docUpload", json!({ "file_path": "/home/user/report.pdf" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::DocUpload { file_path } => {
                assert_eq!(file_path, "/home/user/report.pdf");
            }
            _ => panic!("Expected DocUpload, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_doc_upload_missing_path() {
        let req = make_request("docUpload", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        assert!(matches!(err, RouterError::InvalidParams(_)));
    }

    // --- Team Management RPC tests ---

    #[test]
    fn test_parse_team_spawn_parallel() {
        let req = make_request(
            "teamSpawn",
            json!({
                "count": 3,
                "mode": "parallel",
                "task": "Analyze the codebase"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamSpawn {
                count,
                mode,
                task,
                policy,
                project,
            } => {
                assert_eq!(count, Some(3));
                assert_eq!(mode, "parallel");
                assert_eq!(task, "Analyze the codebase");
                assert!(policy.is_none());
                assert!(project.is_none());
            }
            _ => panic!("Expected TeamSpawn, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_spawn_with_project() {
        let req = make_request(
            "teamSpawn",
            json!({
                "count": 2,
                "mode": "parallel",
                "task": "Build feature",
                "project": "backend"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamSpawn { project, .. } => {
                assert_eq!(project, Some("backend".to_string()));
            }
            _ => panic!("Expected TeamSpawn, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_projects_status() {
        let req = make_request("projectsStatus", json!({ "id_prefix": "p1" }));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(
            method,
            ClientMethod::ProjectsStatus {
                id_prefix: "p1".to_string()
            }
        );
    }

    #[test]
    fn test_parse_team_spawn_sequence() {
        let req = make_request(
            "teamSpawn",
            json!({
                "mode": "sequence",
                "task": "First analyze, then implement"
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamSpawn {
                count, mode, task, ..
            } => {
                assert_eq!(count, None);
                assert_eq!(mode, "sequence");
                assert_eq!(task, "First analyze, then implement");
            }
            _ => panic!("Expected TeamSpawn, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_spawn_with_policy() {
        let req = make_request(
            "teamSpawn",
            json!({
                "mode": "parallel",
                "task": "Test task",
                "policy": {
                    "max_turns_per_agent": 5,
                    "max_cost_per_agent": 1.0
                }
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamSpawn { policy, .. } => {
                assert!(policy.is_some());
                let p = policy.unwrap();
                assert_eq!(p["max_turns_per_agent"], 5);
                assert_eq!(p["max_cost_per_agent"], 1.0);
            }
            _ => panic!("Expected TeamSpawn, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_spawn_missing_required() {
        let req = make_request("teamSpawn", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        assert!(matches!(err, RouterError::InvalidParams(_)));
    }

    #[test]
    fn test_parse_team_list() {
        let req = make_request("teamList", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::TeamList);
    }

    #[test]
    fn test_parse_team_status() {
        let req = make_request("teamStatus", json!({ "team_id": "team-123" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamStatus { team_id } => {
                assert_eq!(team_id, "team-123");
            }
            _ => panic!("Expected TeamStatus, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_status_missing_id() {
        let req = make_request("teamStatus", json!({}));
        let err = parse_client_method(&req).unwrap_err();
        assert!(matches!(err, RouterError::InvalidParams(_)));
    }

    #[test]
    fn test_parse_team_results() {
        let req = make_request("teamResults", json!({ "team_id": "team-456" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamResults { team_id } => {
                assert_eq!(team_id, "team-456");
            }
            _ => panic!("Expected TeamResults, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_abort() {
        let req = make_request("teamAbort", json!({ "team_id": "team-789" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamAbort { team_id } => {
                assert_eq!(team_id, "team-789");
            }
            _ => panic!("Expected TeamAbort, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_execute() {
        let req = make_request("teamExecute", json!({ "team_id": "team-abc" }));
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamExecute { team_id } => {
                assert_eq!(team_id, "team-abc");
            }
            _ => panic!("Expected TeamExecute, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_spawn_and_run() {
        let req = make_request(
            "teamSpawnAndRun",
            json!({
                "mode": "sequence",
                "task": "Build feature",
                "step_by_step": true
            }),
        );
        let method = parse_client_method(&req).unwrap();
        match method {
            ClientMethod::TeamSpawnAndRun {
                mode,
                task,
                step_by_step,
                ..
            } => {
                assert_eq!(mode, "sequence");
                assert_eq!(task, "Build feature");
                assert!(step_by_step);
            }
            _ => panic!("Expected TeamSpawnAndRun, got {:?}", method),
        }
    }

    #[test]
    fn test_parse_team_checkpoint_methods() {
        let req_pause = make_request("teamPause", json!({ "team_id": "team-1" }));
        let method = parse_client_method(&req_pause).unwrap();
        assert_eq!(
            method,
            ClientMethod::TeamPause {
                team_id: "team-1".into()
            }
        );

        let req_resume = make_request(
            "teamResume",
            json!({
                "team_id": "team-1",
                "injected_state": {"foo": "bar"}
            }),
        );
        let method = parse_client_method(&req_resume).unwrap();
        match method {
            ClientMethod::TeamResume {
                team_id,
                injected_state,
            } => {
                assert_eq!(team_id, "team-1");
                assert_eq!(
                    injected_state.unwrap().get("foo"),
                    Some(&serde_json::json!("bar"))
                );
            }
            _ => panic!("Expected TeamResume"),
        }

        let req_inject = make_request(
            "teamInjectState",
            json!({
                "team_id": "team-1",
                "state": {"k": 123}
            }),
        );
        let method = parse_client_method(&req_inject).unwrap();
        match method {
            ClientMethod::TeamInjectState { team_id, state } => {
                assert_eq!(team_id, "team-1");
                assert_eq!(state.get("k"), Some(&serde_json::json!(123)));
            }
            _ => panic!("Expected TeamInjectState"),
        }

        let req_sub = make_request("teamSubscribe", json!({ "team_id": "team-1" }));
        let method = parse_client_method(&req_sub).unwrap();
        assert_eq!(
            method,
            ClientMethod::TeamSubscribe {
                team_id: "team-1".into()
            }
        );
    }

    #[test]
    fn test_parse_session_info_with_empty_map() {
        let req = make_request("session.info", json!({}));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::SessionInfo);
    }

    #[test]
    fn test_parse_session_info_with_null() {
        let req = make_request("session.info", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::SessionInfo);
    }

    #[test]
    fn test_parse_tool_health_with_empty_map() {
        let req = make_request("toolHealth", json!({}));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::ToolHealth);
    }

    #[test]
    fn test_parse_tool_health_with_null() {
        let req = make_request("toolHealth", json!(null));
        let method = parse_client_method(&req).unwrap();
        assert_eq!(method, ClientMethod::ToolHealth);
    }

    #[test]
    fn test_parse_catalog_methods() {
        let req_list = make_request(
            "catalogList",
            json!({ "category": "artifact", "limit": 25 }),
        );
        let method = parse_client_method(&req_list).unwrap();
        match method {
            ClientMethod::CatalogList {
                category,
                project,
                limit,
            } => {
                assert_eq!(category, Some("artifact".into()));
                assert_eq!(project, None);
                assert_eq!(limit, 25);
            }
            _ => panic!("Expected CatalogList"),
        }

        let req_get = make_request(
            "catalogGet",
            json!({ "urn_or_path": "urn:kervan:artifact:myproj:abc" }),
        );
        let method = parse_client_method(&req_get).unwrap();
        match method {
            ClientMethod::CatalogGet { urn_or_path } => {
                assert_eq!(urn_or_path, "urn:kervan:artifact:myproj:abc");
            }
            _ => panic!("Expected CatalogGet"),
        }

        let req_query = make_request("catalogQuery", json!({ "query": "auth" }));
        let method = parse_client_method(&req_query).unwrap();
        match method {
            ClientMethod::CatalogQuery { query, limit, .. } => {
                assert_eq!(query, Some("auth".into()));
                assert_eq!(limit, 50);
            }
            _ => panic!("Expected CatalogQuery"),
        }

        let req_freshness = make_request(
            "catalogFreshness",
            json!({ "urn_or_path": "urn:kervan:artifact:myproj:abc" }),
        );
        let method = parse_client_method(&req_freshness).unwrap();
        match method {
            ClientMethod::CatalogFreshness { urn_or_path, cwd } => {
                assert_eq!(urn_or_path, "urn:kervan:artifact:myproj:abc");
                assert_eq!(cwd, None);
            }
            _ => panic!("Expected CatalogFreshness"),
        }

        let req_watch = make_request(
            "catalogWatch",
            json!({
                "from_seq": 10,
                "stream_prefix": "urn:kervan:doc:",
                "event_types": ["catalog.entry_created"]
            }),
        );
        let method = parse_client_method(&req_watch).unwrap();
        match method {
            ClientMethod::CatalogWatch {
                from_seq,
                stream_prefix,
                event_types,
                filter,
            } => {
                assert_eq!(from_seq, Some(10));
                assert_eq!(stream_prefix, Some("urn:kervan:doc:".into()));
                assert_eq!(event_types, Some(vec!["catalog.entry_created".into()]));
                assert_eq!(filter, None);
            }
            _ => panic!("Expected CatalogWatch"),
        }

        let req_checkpoint = make_request(
            "catalogCheckpoint",
            json!({
                "consumer": "test-consumer",
                "seq": 42
            }),
        );
        let method = parse_client_method(&req_checkpoint).unwrap();
        match method {
            ClientMethod::CatalogCheckpoint { consumer, seq } => {
                assert_eq!(consumer, "test-consumer");
                assert_eq!(seq, Some(42));
            }
            _ => panic!("Expected CatalogCheckpoint"),
        }

        let req_history = make_request(
            "catalogHistory",
            json!({
                "urn_or_path": "urn:kervan:artifact:myproj:report",
                "at": "42",
                "limit": 10
            }),
        );
        let method = parse_client_method(&req_history).unwrap();
        match method {
            ClientMethod::CatalogHistory {
                urn_or_path,
                at,
                limit,
            } => {
                assert_eq!(urn_or_path, "urn:kervan:artifact:myproj:report");
                assert_eq!(at, Some("42".into()));
                assert_eq!(limit, 10);
            }
            _ => panic!("Expected CatalogHistory"),
        }

        let req_why = make_request(
            "catalogWhy",
            json!({
                "urn_or_path": "urn:kervan:artifact:myproj:report",
                "at": "2026-10-04T12:00:00Z"
            }),
        );
        let method = parse_client_method(&req_why).unwrap();
        match method {
            ClientMethod::CatalogWhy { urn_or_path, at } => {
                assert_eq!(urn_or_path, "urn:kervan:artifact:myproj:report");
                assert_eq!(at, Some("2026-10-04T12:00:00Z".into()));
            }
            _ => panic!("Expected CatalogWhy"),
        }

        let req_sub = make_request(
            "catalogSubscribe",
            json!({
                "project": "shared-sdk",
                "urn_prefix": "urn:kervan:artifact:",
                "category": "artifact"
            }),
        );
        let method = parse_client_method(&req_sub).unwrap();
        match method {
            ClientMethod::CatalogSubscribe {
                project,
                urn_prefix,
                category,
            } => {
                assert_eq!(project, Some("shared-sdk".into()));
                assert_eq!(urn_prefix, Some("urn:kervan:artifact:".into()));
                assert_eq!(category, Some("artifact".into()));
            }
            _ => panic!("Expected CatalogSubscribe"),
        }

        let req_unsub = make_request("catalogUnsubscribe", json!({}));
        let method = parse_client_method(&req_unsub).unwrap();
        match method {
            ClientMethod::CatalogUnsubscribe {} => {}
            _ => panic!("Expected CatalogUnsubscribe"),
        }

        let req_unified = make_request(
            "unifiedSearch",
            json!({
                "query": "jwt verifier",
                "scope": "deliverable",
                "cross_project": true,
                "limit": 10
            }),
        );
        let method = parse_client_method(&req_unified).unwrap();
        match method {
            ClientMethod::UnifiedSearch {
                query,
                scope,
                mesh_scope,
                cross_project,
                limit,
            } => {
                assert_eq!(query, "jwt verifier");
                assert_eq!(scope, "deliverable");
                assert_eq!(mesh_scope, None);
                assert!(cross_project);
                assert_eq!(limit, 10);
            }
            _ => panic!("Expected UnifiedSearch"),
        }
    }

    #[test]
    fn test_parse_mesh_scan_with_absent_or_null_params() {
        // Regression: `meshScan` (struct variant, all-optional fields) must accept
        // omitted/null/empty params exactly like pre-probe clients sent them.
        for params in [Value::Null, json!({}), json!([])] {
            let req = make_request("meshScan", params.clone());
            match parse_client_method(&req) {
                Ok(ClientMethod::MeshScan { probe, timeout_ms }) => {
                    assert_eq!(probe, None);
                    assert_eq!(timeout_ms, None);
                }
                other => panic!("meshScan with params {params:?} failed to parse: {other:?}"),
            }
        }

        let req = make_request("meshScan", json!({ "probe": false, "timeout_ms": 250 }));
        match parse_client_method(&req) {
            Ok(ClientMethod::MeshScan { probe, timeout_ms }) => {
                assert_eq!(probe, Some(false));
                assert_eq!(timeout_ms, Some(250));
            }
            other => panic!("meshScan with explicit params failed to parse: {other:?}"),
        }
    }
}
