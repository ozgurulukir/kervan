use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::infra::file_cache::FileCache;
use crate::infra::tool_result_store::ToolResultStore;

/// Tool execution result
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub data: Value,
    pub is_error: bool,
}

/// Input validation result
#[derive(Clone, Debug)]
pub enum ValidationResult {
    Ok,
    Invalid {
        message: String,
        code: Option<String>,
    },
}

/// Permission check result from a tool's perspective
#[derive(Clone, Debug)]
pub enum ToolPermissionCheckResult {
    Allow {
        updated_input: Value,
    },
    Ask {
        message: String,
        updated_input: Value,
    },
    Deny {
        message: String,
    },
}

/// Progress sender trait for tools to report progress
#[async_trait]
pub trait ProgressSender: Send + Sync {
    async fn send_progress(&self, tool_use_id: &str, data: Value);
}

/// JSON Schema representation for tool input
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JsonSchema {
    #[serde(rename = "type")]
    pub schema_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Canonical name for a tool whose surface name changed but whose old names
/// must keep working in permission rules and telemetry.
///
/// The shell tool is advertised as `Shell` on every platform because the name
/// is the first token a model conditions on when picking syntax; `Bash` led a
/// Windows agent to emit bash-isms for a `pwsh` child. `Bash`, `sh` and `pwsh`
/// remain accepted aliases, and existing `Bash(...)` permission rules are
/// normalized to `Shell` rather than silently ignored (#870).
pub fn canonical_tool_name(name: &str) -> Option<&'static str> {
    const SHELL_ALIASES: &[&str] = &["shell", "bash", "sh", "pwsh"];
    if SHELL_ALIASES
        .iter()
        .any(|alias| name.trim().eq_ignore_ascii_case(alias))
    {
        Some("Shell")
    } else {
        None
    }
}

/// Whether two tool names name the same tool, following alias normalization.
pub fn tool_names_equivalent(left: &str, right: &str) -> bool {
    if left.trim().eq_ignore_ascii_case(right.trim()) {
        return true;
    }
    match (canonical_tool_name(left), canonical_tool_name(right)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// Which permission knob widens the boundary for this operation.
/// Lives here (not in `builtins::path_utils`) because the `Tool` trait's
/// `boundary_target` returns it; `path_utils` re-exports it so existing
/// import paths keep working (#963).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryAccess {
    Read,
    Write,
}

impl BoundaryAccess {
    pub(crate) fn config_key(self) -> &'static str {
        match self {
            Self::Read => "permissions.additional_search_dirs",
            Self::Write => "permissions.additional_write_dirs",
        }
    }

    pub(crate) fn remedy(self) -> String {
        let base = format!(
            "To allow it, add a directory to {} or approve it in an interactive permission prompt; a whole-tool allow rule does not widen the boundary.",
            self.config_key()
        );
        match self {
            // #1082: name the default scratch boundary so an agent knows
            // where writes DO work without any grant.
            Self::Write => format!(
                "{} When permissions.allow_temp_scratch_writes is on (the default), scratch writes under the OS temp dir need no grant.",
                base
            ),
            Self::Read => base,
        }
    }
}

/// The core Tool trait that all tools must implement
#[async_trait]
pub trait Tool: Send + Sync {
    /// The unique name of this tool
    fn name(&self) -> &str;

    /// Alternative names for this tool
    fn aliases(&self) -> Vec<&str> {
        vec![]
    }

    /// The canonical action field of this tool's input, used to scope ALLOW
    /// rule glob matching. When `Some`, allow/ask/headless rules match ONLY
    /// this field's value — a decoy field must never satisfy an allow rule.
    /// `None` (default) keeps the legacy behavior of matching the full
    /// serialized input plus known command/path fields. DENY rules always
    /// remain unrestricted regardless of this value.
    fn permission_field(&self) -> Option<&str> {
        None
    }

    /// The out-of-cwd target this invocation would need a boundary grant
    /// for, paired with the access kind that selects the grant bucket
    /// (search vs write dirs). `Some` only when the invocation's path
    /// escapes `cwd` — i.e. the tool's own validator would reject it
    /// without a grant. Default `None`: no boundary target.
    ///
    /// Implementations must validate against `cwd` alone (no extra
    /// granted dirs): filtering by live grants is the executor's job
    /// (`dir_granted`), and counting tool-side granted dirs here would
    /// double-count and change prompt conditions (#963).
    fn boundary_target(&self, _input: &Value, _cwd: &Path) -> Option<(BoundaryAccess, PathBuf)> {
        None
    }

    /// Whether this is a built-in path-taking WRITE tool (`FileWrite`,
    /// `FileEdit`, `NotebookEditTool`) whose own validator confines every
    /// write to the boundary roots. Gates the worktree-scope auto-proceed
    /// (#1332): a worktree-scoped headless agent may skip the Ask prompt
    /// for these tools only, never for shell tools, MCP tools, remote
    /// proxies or alias-registered look-alikes. Default `false` (#1332).
    fn is_builtin_write_path_tool(&self) -> bool {
        false
    }

    /// Rebuild this tool with fresh boundary grant cells scoped to a sandbox
    /// root. Implemented ONLY by built-in path tools whose `call` consults
    /// grant `Arc`s captured at registry build, so a remote runner can rebind
    /// them to its execution root on every call — including the executor's
    /// permission-Allow fast path, which never consults bridge grants.
    /// Default `None`: the tool does not participate in grant rebinding and
    /// must never be replaced by a built-in instance based on its name or
    /// aliases (a custom/MCP tool named `Read` is not a `FileReadTool`).
    fn with_scoped_grants(
        &self,
        _read_grants: crate::permissions::GrantedSearchDirs,
        _write_grants: crate::permissions::GrantedWriteDirs,
    ) -> Option<Arc<dyn Tool>> {
        None
    }

    /// JSON Schema for the tool's input
    fn input_schema(&self) -> JsonSchema;

    /// Whether this tool only reads data (doesn't modify filesystem)
    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    /// Whether this tool is destructive (e.g., deletes files)
    fn is_destructive(&self, _input: &Value) -> bool {
        false
    }

    /// Whether this tool can be safely executed concurrently with other tools
    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    /// Whether this tool is currently enabled
    fn is_enabled(&self) -> bool {
        true
    }

    /// Maximum result size in characters before persisting to disk
    fn max_result_size_chars(&self) -> usize {
        200_000
    }

    /// Execute the tool with the given input
    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError>;

    /// Validate the input before execution
    async fn validate_input(&self, _input: &Value, _context: &ToolContext) -> ValidationResult {
        ValidationResult::Ok
    }

    /// Tool-specific permission check
    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Ask {
            message: format!("Tool '{}' requires permission", self.name()),
            updated_input: Value::Null,
        }
    }

    /// Get the system prompt contribution for this tool
    fn prompt(&self) -> String;

    /// User-facing display name
    fn user_facing_name(&self, _input: Option<&Value>) -> String {
        self.name().to_string()
    }

    /// Whether this tool is advertised as a deferred stub: requests carry
    /// only `{name, short description, minimal placeholder schema}` until the
    /// model invokes the tool or surfaces it via tool search, after which the
    /// full schema rides every request for the rest of the query. No wire
    /// `defer_loading` field is sent (third-party gateways reject unknown
    /// fields); deferral is purely this client's serialization choice, which
    /// keeps the cached prefix small and stable across MCP catalog changes.
    fn is_deferred(&self) -> bool {
        false
    }

    /// Whether `call` observes the context abort signal itself, cancels its
    /// remote work (e.g. `notifications/cancelled` for an MCP tool), and
    /// returns `ToolError::Aborted`. The executor then skips its own select
    /// so the call future is never dropped with server-side work still
    /// running. Default: false (the executor cancels by dropping).
    fn aborts_internally(&self) -> bool {
        false
    }

    /// Short one-line description for deferred tool stubs.
    /// Defaults to the first line of `prompt()`.
    fn short_description(&self) -> String {
        let prompt = self.prompt();
        prompt.lines().next().unwrap_or("").to_string()
    }
}

/// Execution locality indicating where a tool or sub-agent executes (Plan 23D).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExecutionLocality {
    #[default]
    Local,
    Remote {
        node_urn: String,         // e.g., "urn:kervan:node:8f2a..."
        node_alias: String,       // e.g., "gpu-server-01"
        owner_pubkey_hex: String, // Public key fingerprint for provenance
    },
}

/// Context available to tools during execution
#[derive(Clone)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub model: String,
    pub abort_signal: Arc<tokio::sync::watch::Receiver<bool>>,
    /// Shared file cache for reducing redundant file reads.
    pub file_cache: Option<Arc<Mutex<FileCache>>>,
    /// Tool result store for persisting large outputs to disk.
    pub tool_result_store: Option<Arc<ToolResultStore>>,
    /// Model context window (tokens) — propagated from engine config.
    pub context_window: u64,
    /// Auto-compact threshold ratio — propagated from engine config.
    pub auto_compact_threshold_ratio: f64,
    /// Execution locality (Local vs Remote node with owner provenance)
    pub locality: ExecutionLocality,
    /// Originating node URN of the caller, if dispatched across the mesh
    pub caller_node_urn: Option<String>,
}

impl Default for ToolContext {
    fn default() -> Self {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        Self {
            cwd: PathBuf::new(),
            model: String::new(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.8,
            locality: ExecutionLocality::Local,
            caller_node_urn: None,
        }
    }
}

impl ToolContext {
    pub fn new(
        cwd: PathBuf,
        model: String,
        abort_signal: Arc<tokio::sync::watch::Receiver<bool>>,
    ) -> Self {
        Self {
            cwd,
            model,
            abort_signal,
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.8,
            locality: ExecutionLocality::Local,
            caller_node_urn: None,
        }
    }

    pub fn with_locality(mut self, locality: ExecutionLocality) -> Self {
        self.locality = locality;
        self
    }

    pub fn with_caller(mut self, caller_node_urn: Option<String>) -> Self {
        self.caller_node_urn = caller_node_urn;
        self
    }
}

/// Tool execution errors
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("Tool execution failed: {0}")]
    ExecutionFailed(String),
    /// The tool refused the call on policy grounds before doing any work
    /// (e.g. a write-boundary check inside `call`). The executor maps this
    /// to `ToolExecutionKind::Refused`, so health accounting never counts
    /// a guardrail refusal as a tool malfunction (#1400).
    #[error("Tool refused: {0}")]
    Refused(String),
    #[error("Tool timed out after {0}ms")]
    Timeout(u64),
    #[error("Tool was aborted")]
    Aborted,
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}
