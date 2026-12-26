use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;

use super::protocol::JsonRpcRequest;

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("Unknown method: {0}")]
    UnknownMethod(String),
    // Detail kept for daemon log only (`Display` omits serde Rust types/field names, #457).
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
    SwitchModel {
        model: String,
        #[serde(default)]
        session_id: Option<String>,
    },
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
        /// Optional topic key (#1362): writes with the same topic and
        /// category dedup/supersede per `memory.write_policy`.
        #[serde(default)]
        topic_key: Option<String>,
    },
    #[serde(rename = "memoryDelete")]
    MemoryDelete { id: String },
    #[serde(rename = "memoryClear")]
    MemoryClear,
    #[serde(rename = "memoryStats")]
    MemoryStats,
    #[serde(rename = "memoryReload")]
    MemoryReload,
    #[serde(rename = "memoryArchive")]
    MemoryArchive { id: String },
    #[serde(rename = "memoryRestore")]
    MemoryRestore { id: String },
    #[serde(rename = "memoryArchiveList")]
    MemoryArchiveList,
    #[serde(rename = "memoryCleanup")]
    MemoryCleanup,
    #[serde(rename = "memoryProposals")]
    MemoryProposals,
    #[serde(rename = "memoryProposalsApprove")]
    MemoryProposalsApprove { id: String },
    #[serde(rename = "memoryProposalsReject")]
    MemoryProposalsReject { id: String },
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
    #[serde(rename = "projectsRemove")]
    ProjectsRemove { id_prefix: String },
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
    TelemetryStats {
        #[serde(default)]
        since: Option<i64>,
    },
    #[serde(rename = "telemetryTrends")]
    TelemetryTrends { days: u32 },
    #[serde(rename = "telemetryExport")]
    TelemetryExport { format: String },
    #[serde(rename = "telemetryEvents")]
    TelemetryEvents(super::telemetry_params::TelemetryEventsParams),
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
    // Authenticated transports only; grants always persist to GLOBAL config.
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
    EvolutionRateTrajectory {
        rating: String,
        #[serde(default)]
        session_id: Option<String>,
    },
    /// Pending skill candidates, newest first (#1053). Read-only.
    #[serde(rename = "evolution.candidates")]
    EvolutionCandidates {
        #[serde(default)]
        limit: Option<u32>,
    },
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
    #[serde(rename = "sessionsList")]
    SessionsList,
    #[serde(rename = "health")]
    Health,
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
        #[serde(default)]
        projects: Option<Vec<String>>,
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
    #[serde(rename = "meshSetProjects", alias = "mesh.set_projects")]
    MeshSetProjects {
        identifier: String,
        projects: Vec<String>,
    },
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
