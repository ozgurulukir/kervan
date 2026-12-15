pub use crate::engine::api_builder::*;
pub use crate::engine::query_loop::*;
pub use crate::engine::tool_loop::*;
pub mod loop_config;
pub mod turn_sync;

pub use loop_config::EngineServices;

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::api::protocol::CreateMessageRequest;
use crate::api::unified::UnifiedClient;
use crate::engine::compact::pre_query::{
    plan_pre_query_compact, CompactPlan, SessionMemoryState, API_COMPACT_MAX_MESSAGES,
    EMERGENCY_TAIL_KEEP,
};
use crate::engine::git_info::{get_git_info, GitInfo};
use crate::engine::session_memory::SessionMemory;
use crate::engine::token_counter::BudgetStatus;
use crate::models::message::{ApiUserMessage, ContentBlock, Message, MessageContent, Usage};
use crate::tools::trait_def::{ProgressSender, Tool};

/// Constant representing zero usage, useful for initialization.
pub const EMPTY_USAGE: Usage = Usage {
    input_tokens: 0,
    output_tokens: 0,
    cache_creation_input_tokens: None,
    cache_read_input_tokens: None,
};

/// Configuration for the QueryEngine.
pub struct QueryEngineConfig {
    pub cwd: PathBuf,
    /// Static tool list used when `tool_registry` is None (tests, headless
    /// engines that snapshot at construction).
    pub tools: Vec<Arc<dyn Tool>>,
    /// Optional tool names to exclude when snapshotting from `tool_registry`
    /// or from static `tools` (e.g. FileEditTool in Home Base).
    pub excluded_tools: Vec<String>,
    /// Live catalog: when set, each query snapshots the registry instead of
    /// using `tools`, so mid-session catalog refreshes are observed.
    pub tool_registry: Option<crate::tools::registry::ToolRegistryHandle>,
    pub api_client: Arc<UnifiedClient>,
    pub model: String,
    pub thinking_config: ThinkingConfig,
    pub max_turns: Option<u32>,
    pub max_budget_usd: Option<f64>,
    pub custom_system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub session_id: Option<String>,
    pub fallback_models: Vec<String>,
    pub max_retries_per_model: u32,
    /// Model context window (tokens). Default: 200_000 (Claude).
    pub context_window: u64,
    /// Auto-compact threshold as fraction of `context_window`. Default: 0.7.
    pub auto_compact_threshold_ratio: f64,
    /// Output token cap sent with each model request (default 16_384).
    pub max_tokens: u32,
    /// Per-query token ceiling (input + output). None = unlimited. Driven by
    /// team policies (`max_tokens_per_agent`); interactive engines leave it
    /// unset and rely on `max_budget_usd` for cost-based protection.
    pub max_tokens_budget: Option<u64>,
    /// For sub-agents: the turn_id of the parent agent's current turn.
    pub parent_turn_id: Option<u32>,
    /// For sub-agents: a short label describing the task (shown in CLI).
    pub agent_label: Option<String>,
    /// Team run id when this engine is a team sub-agent (#382). Stamped onto
    /// the recorded trajectory so team work is attributable.
    pub team_id: Option<String>,
    /// Background task id when this engine is a background task agent (#382).
    pub task_id: Option<String>,
    /// Session memory for rolling summaries (optional — only created when session_id is set).
    pub session_memory: Option<Arc<SessionMemory>>,
    /// Daemon-injected services (telemetry, evolution, memory store,
    /// file cache, tool result store, tool health, permission bridge,
    /// sessions dir) grouped into one bundle (#962).
    pub services: EngineServices,
    /// Micro-compact thresholds for clearing old large tool results before
    /// each API call. Defaults to the historical 24h / 8KB backstop.
    pub micro_compact: MicroCompactConfig,
    /// Ceiling timeout for streaming model API calls in seconds (default 300).
    pub api_timeout_secs: u64,
}

/// Thresholds governing `micro_compact`: a tool result is replaced with a
/// placeholder when it is BOTH older than `min_age_secs` AND serialized
/// larger than `min_chars`, and it sits outside the most recent messages.
#[derive(Clone, Copy, Debug)]
pub struct MicroCompactConfig {
    pub min_age_secs: u64,
    pub min_chars: usize,
}

impl Default for MicroCompactConfig {
    fn default() -> Self {
        Self {
            min_age_secs: 86_400,
            min_chars: 8_192,
        }
    }
}

impl MicroCompactConfig {
    /// Effectively disabled — nothing is old or large enough. Test helper.
    pub fn disabled() -> Self {
        Self {
            min_age_secs: u64::MAX,
            min_chars: usize::MAX,
        }
    }
}

impl From<&crate::config::KervanConfig> for MicroCompactConfig {
    fn from(config: &crate::config::KervanConfig) -> Self {
        Self {
            min_age_secs: config.micro_compact_min_age_secs,
            min_chars: config.micro_compact_min_chars,
        }
    }
}

/// Thinking mode configuration for the LLM.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum ThinkingConfig {
    #[serde(rename = "disabled")]
    Disabled,
    #[serde(rename = "adaptive")]
    Adaptive,
    #[serde(rename = "enabled")]
    Enabled { budget_tokens: u32 },
}

/// Events yielded by the QueryEngine during message processing.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EngineEvent {
    #[serde(rename = "assistant_chunk")]
    AssistantChunk {
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
    },
    #[serde(rename = "thinking_chunk")]
    ThinkingChunk { content: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        tool_name: String,
        input: Value,
        tool_use_id: String,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        output: Value,
        is_error: bool,
    },
    #[serde(rename = "permission_request")]
    PermissionRequest {
        tool_name: String,
        input: Value,
        tool_use_id: String,
        /// The auto-deny window the daemon itself will enforce for THIS ask —
        /// read live per prompt, so clients can mirror the same schedule.
        ask_timeout_secs: u64,
        /// Resolved absolute target when the prompt exists because it falls
        /// outside the tool's boundary (Glob/Grep search or FileWrite/FileEdit
        /// write). Optional; lets gateways show the real path instead of the
        /// raw input JSON blob.
        #[serde(skip_serializing_if = "Option::is_none")]
        target_path: Option<String>,
    },
    #[serde(rename = "progress")]
    Progress { tool_use_id: String, data: Value },
    #[serde(rename = "state_update")]
    StateUpdate { patch: Value },
    #[serde(rename = "model_fallback")]
    ModelFallback {
        from_model: String,
        to_model: String,
    },
    /// Emitted at the start of each LLM turn (one API call + tool loop).
    #[serde(rename = "turn_start")]
    TurnStart {
        turn_id: u32,
        parent_turn_id: Option<u32>,
        agent_label: Option<String>,
    },
    /// Emitted when a turn completes (after all tool calls for that turn).
    #[serde(rename = "turn_end")]
    TurnEnd {
        turn_id: u32,
        duration_ms: u64,
        tool_count: u32,
        input_tokens: u64,
        output_tokens: u64,
    },
    #[serde(rename = "result")]
    Result(QueryResult),
    #[serde(rename = "error")]
    Error(EngineError),
    /// System warning (non-fatal error worth surfacing to user, e.g. memory write failure).
    #[serde(rename = "system_warning")]
    SystemWarning { message: String },
}

/// Result of a completed query.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueryResult {
    pub status: QueryStatus,
    /// Structured failure info when `status` is `Error` (e.g. the fallback
    /// chain was exhausted); error-first consumers keep using the separate
    /// `EngineEvent::Error`, this mirrors it on the terminal Result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<EngineError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub total_cost_usd: f64,
    pub usage: Usage,
    pub num_turns: u32,
    pub duration_ms: u64,
}

/// Status of a completed query.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum QueryStatus {
    #[serde(rename = "complete")]
    Complete,
    #[serde(rename = "max_turns")]
    MaxTurns,
    #[serde(rename = "aborted")]
    Aborted,
    #[serde(rename = "error")]
    Error,
}

/// Error information from the engine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngineError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Result of a context compaction operation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactResult {
    pub tokens_saved: u64,
    pub summary_tokens: u64,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

/// Tracks compact history to adaptively tune the keep_recent parameter.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdaptiveCompactTracker {
    /// History of compact results for feedback analysis.
    pub history: Vec<CompactFeedback>,
    /// Current adaptive keep_recent value (messages, not turns).
    pub keep_recent: usize,
    /// Running average compression ratio.
    pub avg_compression_ratio: f64,
    /// Running average information loss score (0.0 = no loss, 1.0 = severe).
    pub avg_loss_score: f64,
    /// Number of compacts performed.
    pub compact_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactFeedback {
    /// Compression ratio: tokens_saved / tokens_before.
    pub compression_ratio: f64,
    /// Tokens before compact.
    pub tokens_before: u64,
    /// Tokens after compact.
    pub tokens_after: u64,
    /// Whether the user re-asked about pre-compact content within next 3 turns.
    pub user_repeated_topic: bool,
    /// Timestamp.
    pub timestamp: String,
}

impl AdaptiveCompactTracker {
    pub fn new() -> Self {
        Self {
            history: Vec::new(),
            keep_recent: 10, // start with default
            avg_compression_ratio: 0.0,
            avg_loss_score: 0.0,
            compact_count: 0,
        }
    }

    /// Record a compact result and adjust keep_recent for next time.
    pub fn record_compact(&mut self, result: &CompactResult, user_repeated: bool) {
        let ratio = if result.tokens_before > 0 {
            result.tokens_saved as f64 / result.tokens_before as f64
        } else {
            0.0
        };

        self.history.push(CompactFeedback {
            compression_ratio: ratio,
            tokens_before: result.tokens_before,
            tokens_after: result.tokens_after,
            user_repeated_topic: user_repeated,
            timestamp: chrono::Utc::now().to_rfc3339(),
        });

        // Keep only last 50 records
        if self.history.len() > 50 {
            self.history.drain(0..self.history.len() - 50);
        }

        self.compact_count += 1;

        // Update running averages
        self.avg_compression_ratio = self
            .history
            .iter()
            .map(|h| h.compression_ratio)
            .sum::<f64>()
            / self.history.len() as f64;

        let loss_entries: Vec<f64> = self
            .history
            .iter()
            .map(|h| if h.user_repeated_topic { 0.3 } else { 0.0 })
            .collect();
        self.avg_loss_score = loss_entries.iter().sum::<f64>() / loss_entries.len() as f64;

        // Adaptive adjustment logic:
        // If loss is high (>0.15), increase keep_recent to preserve more context
        // If compression is poor (<0.3) and loss is low, decrease keep_recent to compact more aggressively
        if self.avg_loss_score > 0.15 {
            // Too much information loss — keep more messages
            self.keep_recent = (self.keep_recent + 4).min(30);
        } else if self.avg_compression_ratio < 0.3 && self.avg_loss_score < 0.05 {
            // Poor compression, low loss — compact more aggressively
            self.keep_recent = if self.keep_recent > 6 {
                self.keep_recent - 2
            } else {
                6
            };
        } else if self.avg_loss_score < 0.05 && self.avg_compression_ratio > 0.6 {
            // Good compression, low loss — current setting works well
            // Slight decrease to save more tokens
            self.keep_recent = if self.keep_recent > 8 {
                self.keep_recent - 1
            } else {
                8
            };
        }
        // else: moderate performance, keep current setting
    }

    /// Get the recommended keep_recent value.
    pub fn recommended_keep_recent(&self) -> usize {
        self.keep_recent
    }
}

impl Default for AdaptiveCompactTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// A cached rule file from `.kervan/rules/*.md`.
#[derive(Clone, Debug)]
pub struct CachedRule {
    pub filename: String,
    pub content: String,
    pub paths_pattern: Option<String>,
}

/// The core QueryEngine that orchestrates LLM calls, tool execution, and message management.
pub struct QueryEngine {
    config: QueryEngineConfig,
    messages: Vec<Message>,
    pending_messages: Option<Arc<tokio::sync::Mutex<Vec<Message>>>>,
    abort_tx: watch::Sender<bool>,
    abort_rx: watch::Receiver<bool>,
    total_usage: Usage,
    token_counter: Arc<tokio::sync::Mutex<crate::engine::token_counter::TokenCounter>>,
    /// Consecutive compact failures — triggers circuit breaker at MAX_COMPACT_FAILURES.
    compact_fail_count: usize,
    /// Cached project instructions + stat signature; stat-refreshed per turn (#1143).
    cached_project_instructions: Arc<std::sync::Mutex<loop_config::CachedInstructions>>,
    /// Cached rule files (loaded once in new()).
    cached_rules_raw: Vec<CachedRule>,
    /// Cached git info (loaded once in new(), refreshed async each turn).
    cached_git_info: Option<GitInfo>,
    /// Intent predictor for context warmup (shared with warmup task).
    intent_predictor: Arc<tokio::sync::Mutex<crate::engine::intent_predictor::IntentPredictor>>,
    /// Warmup manager — preloads resources predicted from user input.
    warmup_manager: Arc<tokio::sync::Mutex<crate::engine::warmup::WarmupManager>>,
}

impl QueryEngine {
    /// Create a new QueryEngine with the given configuration.
    pub fn new(config: QueryEngineConfig) -> Self {
        let (abort_tx, abort_rx) = watch::channel(false);
        let token_counter = Arc::new(tokio::sync::Mutex::new(
            crate::engine::token_counter::TokenCounter::new(
                config.context_window,
                config.auto_compact_threshold_ratio,
            ),
        ));
        // Pre-load caches (instructions stat-refresh per turn, #1143)
        let cached_project_instructions = Arc::new(std::sync::Mutex::new(
            loop_config::CachedInstructions::load(&config.services, &config.cwd),
        ));
        let cached_rules_raw = load_all_rule_files(&config.cwd);
        let cached_git_info = get_git_info(&config.cwd);

        // Context warmup: intent predictor + warmup manager share the file cache.
        let intent_predictor = Arc::new(tokio::sync::Mutex::new(
            crate::engine::intent_predictor::IntentPredictor::new(),
        ));
        let warmup_manager = Arc::new(tokio::sync::Mutex::new(
            crate::engine::warmup::WarmupManager::new(
                config.cwd.clone(),
                config.services.file_cache.as_ref().map(Arc::clone),
            ),
        ));

        Self {
            config,
            messages: Vec::new(),
            pending_messages: None,
            abort_tx,
            abort_rx,
            total_usage: EMPTY_USAGE,
            token_counter,
            compact_fail_count: 0,
            cached_project_instructions,
            cached_rules_raw,
            cached_git_info,
            intent_predictor,
            warmup_manager,
        }
    }

    /// Signal the engine to abort the current operation.
    pub fn abort(&self) {
        let _ = self.abort_tx.send(true);
    }

    /// Shared warmup manager (for inspecting rule usage stats and the warm
    /// file cache).
    pub fn warmup_manager_arc(
        &self,
    ) -> Arc<tokio::sync::Mutex<crate::engine::warmup::WarmupManager>> {
        Arc::clone(&self.warmup_manager)
    }

    /// Shared intent predictor (for recording actual intents / accuracy).
    pub fn intent_predictor_arc(
        &self,
    ) -> Arc<tokio::sync::Mutex<crate::engine::intent_predictor::IntentPredictor>> {
        Arc::clone(&self.intent_predictor)
    }

    /// Manually refresh the cached project instructions and rules.
    pub fn refresh_context_cache(&mut self) {
        let mut cached = self
            .cached_project_instructions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cached.reload(&self.config.services, &self.config.cwd);
        self.cached_rules_raw = load_all_rule_files(&self.config.cwd);
        self.cached_git_info = get_git_info(&self.config.cwd);
    }

    /// Check whether the engine has been aborted.
    pub fn is_aborted(&self) -> bool {
        *self.abort_rx.borrow()
    }

    /// Get a reference to the conversation message history.
    pub fn get_messages(&self) -> &[Message] {
        &self.messages
    }

    /// Replace the conversation message history (used for session resume).
    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.messages = messages;
    }

    /// Load and apply a persisted token baseline for fast startup.
    pub async fn load_token_baseline(&self, session_id: &str) {
        let sid = session_id.to_string();
        let baseline = tokio::task::spawn_blocking(move || {
            crate::engine::token_counter::TokenCounter::load_baseline(&sid)
        })
        .await
        .ok()
        .flatten();
        if let Some(baseline) = baseline {
            let mut counter = self.token_counter.lock().await;
            counter.apply_baseline(baseline);
        }
    }

    /// Seed the new session's memory with a summary from a previous session.
    pub async fn seed_session_memory(&self, summary: &str) {
        if let Some(ref sm) = self.config.session_memory {
            if !summary.is_empty() {
                sm.update(summary.to_string()).await;
            }
        }
    }

    /// Get a reference to the session memory (if configured).
    pub fn get_session_memory(&self) -> &Option<Arc<SessionMemory>> {
        &self.config.session_memory
    }

    /// Expose the token counter Arc for external use.
    pub fn token_counter_arc(
        &self,
    ) -> Arc<tokio::sync::Mutex<crate::engine::token_counter::TokenCounter>> {
        Arc::clone(&self.token_counter)
    }

    /// Get a reference to the accumulated usage statistics.
    pub fn get_usage(&self) -> &Usage {
        &self.total_usage
    }

    /// Update the thinking configuration at runtime.
    pub fn update_thinking_config(&mut self, config: ThinkingConfig) {
        self.config.thinking_config = config;
    }

    /// Update the model at runtime.
    pub fn update_model(&mut self, model: String) {
        self.config.model = model;
    }

    /// Update the working directory at runtime.
    pub fn update_cwd(&mut self, cwd: std::path::PathBuf) {
        self.config.cwd = cwd;
    }

    /// Update the session ID at runtime (used when switching projects).
    pub fn update_session_id(&mut self, session_id: String) {
        self.config.session_id = Some(session_id);
    }

    /// Get the current model name.
    pub fn get_model(&self) -> &str {
        &self.config.model
    }

    /// Get the session ID (if configured).
    pub fn get_session_id(&self) -> Option<&str> {
        self.config.session_id.as_deref()
    }

    /// Get the working directory.
    pub fn get_cwd(&self) -> &Path {
        &self.config.cwd
    }

    /// Remove trailing assistant messages that have tool_use blocks without
    /// a following tool_result user message.
    /// Clean up message history to ensure it's in a valid state for the next API call.
    /// Fixes: consecutive user messages, trailing tool_use without tool_result, etc.
    fn cleanup_incomplete_tool_calls(&mut self) {
        if self.messages.is_empty() {
            return;
        }

        // ---- Pass 0: orphan tool_result removal ----
        // A tool_result whose tool_use id appears nowhere in the history
        // (typically a mid-turn restore slice or a dropped assistant) would
        // 400 the API. Strip the blocks; drop user messages left with an
        // empty content array. Runs before Pass 1 so stub injection never
        // fires for blocks removed here.
        let (all_tool_use_ids, all_tool_result_ids) = collect_tool_ids(&self.messages);
        let orphans: std::collections::HashSet<String> = all_tool_result_ids
            .difference(&all_tool_use_ids)
            .cloned()
            .collect();
        if !orphans.is_empty() {
            let removed = strip_orphan_tool_result_blocks(&mut self.messages, &orphans);
            debug!(
                "Cleanup: removed {} orphan tool_result block(s) ({} id(s))",
                removed,
                orphans.len()
            );
        }

        // ---- Pass 1: middle-of-history orphan tool_use repair ----
        // Scan every assistant message; for each tool_use id, the NEXT user
        // message must contain a tool_result with the same id. Any missing id
        // gets a stub tool_result inserted so the API call won't 400.
        let mut i = 0usize;
        while i < self.messages.len() {
            // Collect tool_use ids from this assistant message (if any)
            let tool_use_ids: Vec<String> = match &self.messages[i].content {
                MessageContent::Assistant { message, .. } => message
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::ToolUse { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };

            if !tool_use_ids.is_empty() {
                // The next message must be a user message with matching tool_results.
                let next_idx = i + 1;
                let next_is_user_with_results = matches!(
                    self.messages.get(next_idx).map(|m| &m.content),
                    Some(MessageContent::User { .. })
                );

                if next_is_user_with_results {
                    let present: std::collections::HashSet<String> =
                        match &self.messages[next_idx].content {
                            MessageContent::User { message, .. } => {
                                extract_tool_result_ids(message).into_iter().collect()
                            }
                            _ => std::collections::HashSet::new(),
                        };
                    let missing: Vec<String> = tool_use_ids
                        .iter()
                        .filter(|id| !present.contains(*id))
                        .cloned()
                        .collect();
                    if !missing.is_empty() {
                        if let MessageContent::User { message, .. } =
                            &mut self.messages[next_idx].content
                        {
                            // The follow-up user message may be a plain text
                            // string (the model answered; the tool result was
                            // lost): convert it to a block array so the stub
                            // has somewhere to land.
                            if message.content.is_string() {
                                let text = message.content.as_str().unwrap_or_default().to_string();
                                message.content = Value::Array(vec![serde_json::json!({
                                    "type": "text",
                                    "text": text
                                })]);
                            }
                            let mut injected = 0usize;
                            for id in &missing {
                                if let Value::Array(ref mut arr) = &mut message.content {
                                    arr.push(serde_json::json!({
                                        "type": "tool_result",
                                        "tool_use_id": id,
                                        "content": "[Tool execution interrupted — result missing]",
                                        "is_error": true,
                                    }));
                                    injected += 1;
                                }
                            }
                            if injected > 0 {
                                debug!(
                                    "Cleanup: injecting stub tool_results for {} missing id(s) at msg[{}]",
                                    injected, next_idx
                                );
                            }
                        }
                    }
                } else {
                    // No user message after assistant-with-tool_use → drop this assistant
                    // (and let the trailing pass below clean up duplicates).
                    debug!("Cleanup: dropping mid-history assistant with no following user msg at idx {}", i);
                    self.messages.remove(i);
                    continue; // re-check same index
                }
            }
            i += 1;
        }

        // ---- Pass 2: original trailing cleanup (preserved) ----
        loop {
            if self.messages.is_empty() {
                break;
            }
            let last = &self.messages[self.messages.len() - 1];
            match &last.content {
                MessageContent::Assistant { message, .. } => {
                    let has_tool_use = message
                        .content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::ToolUse { .. }));
                    if has_tool_use {
                        debug!("Cleanup: removing trailing incomplete tool_use assistant message");
                        self.messages.pop();
                        continue;
                    }
                    break;
                }
                MessageContent::User { .. } => {
                    if self.messages.len() >= 2 {
                        let prev = &self.messages[self.messages.len() - 2];
                        let prev_is_user = matches!(&prev.content, MessageContent::User { .. });
                        if prev_is_user {
                            debug!("Cleanup: removing duplicate consecutive user message");
                            self.messages.pop();
                            continue;
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
    }

    /// Execute context compaction.
    ///
    /// Keeps the most recent `keep_recent` (4) messages and summarises the
    /// older ones via the API, replacing them with a single
    /// `CompactBoundary` system message that contains the summary.
    pub async fn compact(&mut self) -> Result<CompactResult, EngineError> {
        let keep_recent: usize = 4;

        let tokens_before = estimate_tokens(&self.messages);

        if self.messages.len() <= keep_recent {
            return Ok(CompactResult {
                tokens_saved: 0,
                summary_tokens: 0,
                tokens_before,
                tokens_after: tokens_before,
            });
        }

        let mut split = self.messages.len() - keep_recent;

        // Ensure we don't split between tool calls and their results.
        // If old_messages ends with an assistant message containing tool_use,
        // we need to either:
        // 1. Include ALL following tool_result messages in old_messages, OR
        // 2. Move the assistant message to recent_messages (if results are incomplete)
        // This handles cases where one assistant message has multiple tool_use blocks.
        if split > 0 && split < self.messages.len() {
            if let MessageContent::Assistant { message, .. } = &self.messages[split - 1].content {
                // Extract all tool_use IDs from the assistant message
                let tool_use_ids: Vec<&str> = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
                        _ => None,
                    })
                    .collect();

                if !tool_use_ids.is_empty() {
                    // Scan forward to find all corresponding tool_result messages
                    let mut found_results: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    let mut next_idx = split;

                    while next_idx < self.messages.len() {
                        if let MessageContent::User { message, .. } =
                            &self.messages[next_idx].content
                        {
                            let result_ids = extract_tool_result_ids(message);
                            for id in result_ids {
                                if tool_use_ids.contains(&id.as_str()) {
                                    found_results.insert(id);
                                }
                            }
                            // Stop if we've found all tool_use results
                            if found_results.len() == tool_use_ids.len() {
                                break;
                            }
                        }
                        next_idx += 1;
                    }

                    // If we found all tool_result messages, include them in old_messages
                    // Otherwise, move the assistant message to recent_messages to avoid orphaning tool_results
                    if found_results.len() == tool_use_ids.len() {
                        split = next_idx + 1;
                    } else {
                        // Not all results found - move assistant message to recent_messages
                        // This ensures tool_use blocks stay with their tool_result blocks
                        // Safety: ensure split doesn't go below 1
                        if split > 1 {
                            split -= 1;
                        }
                    }
                }
            }
        }

        let old_messages = &self.messages[..split];
        let recent_messages = self.messages[split..].to_vec();

        // Build a summarisation prompt from the old messages (truncate to avoid exceeding API limits)
        let raw_summary = format_messages_for_summary(old_messages);
        let max_summary_chars: usize = 60_000; // ~15k tokens, safe for most APIs
        let truncated_summary = if raw_summary.len() > max_summary_chars {
            format!(
                "{}...\n\n[Conversation truncated, {} total chars]",
                raw_summary
                    .chars()
                    .take(max_summary_chars)
                    .collect::<String>(),
                raw_summary.len()
            )
        } else {
            raw_summary
        };
        let summary_prompt = format!(
            "Summarize the following conversation history concisely, \
             preserving key context, decisions, and file changes:\n\n{}",
            truncated_summary
        );

        // Call the API (non-streaming) to produce a summary.
        // If the API call fails (e.g. 500, context too large), fall back to simple truncation.
        let summary = match self.call_api_for_summary(&summary_prompt).await {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "Compact: summary API failed ({}), falling back to truncation",
                    e.message
                );
                // Fallback: just use a brief note instead of a real summary
                format!(
                    "[Previous conversation ({} messages) was truncated due to context limits]",
                    old_messages.len()
                )
            }
        };

        let old_token_count = estimate_tokens(old_messages);
        let summary_token_count = estimate_tokens_str(&summary);

        // Build the compact boundary message
        let boundary = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::System {
                subtype: crate::models::message::SystemSubtype::CompactBoundary,
                content: summary,
            },
        };

        // Replace messages: boundary + recent
        self.messages = vec![boundary];
        self.messages.extend(recent_messages);

        if let Some(ref sm) = self.config.session_memory {
            sm.set_message_count(self.messages.len());
        }

        let tokens_after = estimate_tokens(&self.messages);

        Ok(CompactResult {
            tokens_saved: old_token_count.saturating_sub(summary_token_count),
            summary_tokens: summary_token_count,
            tokens_before,
            tokens_after,
        })
    }

    /// Call the API to generate a summary of old messages.
    async fn call_api_for_summary(&self, prompt: &str) -> Result<String, EngineError> {
        let request = CreateMessageRequest {
            model: self.config.model.clone(),
            messages: vec![serde_json::json!({
                "role": "user",
                "content": prompt,
            })],
            system: Some(vec![serde_json::json!({
                "type": "text",
                "text": "You are a conversation summariser. Produce a concise summary.",
            })]),
            tools: None,
            max_tokens: 4096,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: self.config.session_id.clone(),
        };

        let stream_result = self.config.api_client.create_message_stream(request).await;
        let mut stream = match stream_result {
            Ok(s) => s,
            Err(e) => {
                return Err(EngineError {
                    code: "api_error".to_string(),
                    message: format!("Failed to call API for summary: {}", e),
                    details: None,
                });
            }
        };

        let mut summary_text = String::new();
        loop {
            let event_result = tokio::select! {
                r = stream.next() => r,
                _ = crate::engine::wait_for_abort(self.abort_rx.clone()) => {
                    debug!("Aborted during summary streaming");
                    break;
                }
            };
            let Some(event_result) = event_result else {
                break;
            };
            match event_result {
                Ok(event) => match event {
                    crate::api::protocol::ApiStreamEvent::ContentBlockDelta { delta, .. } => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            summary_text.push_str(text);
                        }
                    }
                    crate::api::protocol::ApiStreamEvent::MessageStop => break,
                    crate::api::protocol::ApiStreamEvent::Error { error } => {
                        return Err(EngineError {
                            code: error.error_type,
                            message: error.message,
                            details: None,
                        });
                    }
                    _ => {}
                },
                Err(e) => {
                    return Err(EngineError {
                        code: "stream_error".to_string(),
                        message: format!("{}", e),
                        details: None,
                    });
                }
            }
        }

        if summary_text.is_empty() {
            warn!(
                "Compact: API returned empty summary (model: {})",
                self.config.model
            );
            return Err(EngineError {
                code: "empty_summary".to_string(),
                message:
                    "API returned an empty summary. Try /compact again or reduce conversation size."
                        .to_string(),
                details: None,
            });
        }

        Ok(summary_text)
    }

    /// Submit a user message and process the response loop.
    /// Returns a receiver that yields EngineEvent items.
    pub async fn submit_message(&mut self, prompt: String) -> mpsc::Receiver<EngineEvent> {
        self.submit_message_with_attachments(prompt, None).await
    }

    /// Execute a pre-query compaction plan (#964); returns whether the
    /// history changed. A failed API compact increments
    /// `compact_fail_count`; a no-op session-memory result deliberately
    /// does not fall through to the tail-trim.
    async fn execute_pre_query_compact(&mut self, plan: CompactPlan, token_estimate: u64) -> bool {
        let msg_count = self.messages.len();
        match plan {
            CompactPlan::Skip => false,
            CompactPlan::Compact => {
                debug!(
                    "Pre-query auto-compact ({} messages, {} tokens)",
                    msg_count, token_estimate
                );
                match self.compact().await {
                    Ok(result) => {
                        info!(
                            "Auto-compact: {} -> {} tokens (saved {})",
                            result.tokens_before, result.tokens_after, result.tokens_saved
                        );
                        self.compact_fail_count = 0;
                        true
                    }
                    Err(e) => {
                        warn!("Auto-compact failed: {}, continuing anyway", e.message);
                        self.compact_fail_count += 1;
                        false
                    }
                }
            }
            CompactPlan::SessionMemory => {
                // Too many messages for an API compact (e.g. Tier-3 resume
                // loaded thousands) — session_memory needs no API call.
                debug!("Pre-query: {} messages is too many for API compact, trying session_memory_compact", msg_count);
                if let Some(ref sm) = self.config.session_memory {
                    if !sm.is_available() {
                        return false;
                    }
                    let mut msgs = self.messages.to_vec();
                    if session_memory_compact(&mut msgs, &sm.get()) {
                        self.messages = msgs;
                        sm.set_message_count(self.messages.len());
                        info!(
                            "Session-memory compact applied ({} messages remaining)",
                            self.messages.len()
                        );
                        return true;
                    }
                }
                false
            }
            CompactPlan::TailTrim => {
                // Last resort: keep only the most recent messages. The
                // planner only routes here above the API cap, but a
                // hand-built plan on a short history must stay a no-op.
                if msg_count <= EMERGENCY_TAIL_KEEP {
                    return false;
                }
                let tail: Vec<_> = self.messages
                    [self.messages.len().saturating_sub(EMERGENCY_TAIL_KEEP)..]
                    .to_vec();
                if self.config.session_memory.is_some() {
                    warn!(
                        "Emergency tail-trim: {} → {} messages",
                        msg_count,
                        tail.len()
                    );
                } else {
                    warn!(
                        "Emergency tail-trim (no session_memory): {} → {} messages",
                        msg_count,
                        tail.len()
                    );
                }
                self.messages = tail;
                true
            }
        }
    }

    pub async fn submit_message_with_attachments(
        &mut self,
        prompt: String,
        attachments: Option<Vec<serde_json::Value>>,
    ) -> mpsc::Receiver<EngineEvent> {
        // Reset abort flag for the new query
        let _ = self.abort_tx.send(false);

        let (tx, rx) = mpsc::channel(256);

        let _ = tx
            .send(EngineEvent::Progress {
                tool_use_id: String::new(),
                data: serde_json::json!({"message": "Cleaning up previous state..."}),
            })
            .await;

        // Clean up any mess from previous errors/aborts before adding new message
        self.cleanup_incomplete_tool_calls();

        // Build user message content: plain string or multimodal array
        let content = if let Some(att) = attachments {
            if att.is_empty() {
                Value::String(prompt.clone())
            } else {
                let mut blocks: Vec<Value> = Vec::new();
                for a in att {
                    blocks.push(a);
                }
                if !prompt.is_empty() {
                    blocks.push(serde_json::json!({"type": "text", "text": prompt}));
                }
                Value::Array(blocks)
            }
        } else {
            Value::String(prompt.clone())
        };

        // Build the user message and append to history
        let user_msg = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content,
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        self.messages.push(user_msg);

        // ── Context warmup (Task 4): predict intents and preload resources ──
        // Fully async via tokio::spawn — never blocks the main query flow.
        {
            let predictor = Arc::clone(&self.intent_predictor);
            let warmup = Arc::clone(&self.warmup_manager);
            let prompt_text = prompt.clone();
            tokio::spawn(async move {
                let intents = {
                    let mut p = predictor.lock().await;
                    p.predict_multi(&prompt_text, 3, 0.1)
                };
                let mut w = warmup.lock().await;
                let result = w.warmup(&prompt_text, &intents).await;
                if !result.matched_rules.is_empty() {
                    debug!(
                        "Context warmup: rules={:?}, files={}, skills={:?}",
                        result.matched_rules,
                        result.warmed_files.len(),
                        result.preload_skills,
                    );
                }
            });
        }

        // ── Token budget check: auto-compact if context is too large ──
        let _ = tx
            .send(EngineEvent::Progress {
                tool_use_id: String::new(),
                data: serde_json::json!({"message": "Estimating token usage..."}),
            })
            .await;
        // Threshold and context window come from KervanConfig (default 70% of 200K).
        // The TokenCounter uses tiktoken + API-calibrated baselines for accuracy.
        // Pre-compute both should_compact and budget_status in a single lock+estimate pass.
        let (token_threshold_exceeded, initial_budget) = {
            let counter = self.token_counter.lock().await;
            let est = counter.current_estimate(&self.messages);
            let exceeded = counter.should_compact_given(est);
            let budget = counter.budget_status_given(est);
            (exceeded, (budget, est))
        };
        // Whether pre-query compaction changed the history: when it did,
        // the precomputed budget above is stale — hand the loop `None` so
        // turn 0 re-estimates instead of compacting a second time (#439).
        // The pure planner (#964) decides; the executor applies the plan.
        // The planner only consults session-memory state above the API
        // compact cap; skip the availability probe (lock + trim) otherwise.
        let session_memory_state =
            if token_threshold_exceeded && self.messages.len() > API_COMPACT_MAX_MESSAGES {
                match &self.config.session_memory {
                    None => SessionMemoryState::None,
                    Some(sm) if sm.is_available() => SessionMemoryState::Available,
                    Some(_) => SessionMemoryState::Unavailable,
                }
            } else {
                SessionMemoryState::None
            };
        let pre_query_compacted = self
            .execute_pre_query_compact(
                plan_pre_query_compact(
                    self.messages.len(),
                    token_threshold_exceeded,
                    session_memory_state,
                ),
                initial_budget.1,
            )
            .await;

        // Build the config for the spawned loop (#962): the hand-copy
        // lives in QueryLoopConfig::from_engine now; the caller only owns
        // the #439 initial-budget nulling (a pre-query compaction
        // invalidated the estimate taken before it, so turn 0 must
        // re-estimate instead of compacting a second time).
        let loop_config = QueryLoopConfig::from_engine(
            self,
            loop_config::PerQueryParams {
                initial_budget: if pre_query_compacted {
                    None
                } else {
                    Some(initial_budget)
                },
            },
        )
        .await;

        let messages_shared = Arc::new(tokio::sync::Mutex::new(self.messages.clone()));
        let messages_for_task = Arc::clone(&messages_shared);

        tokio::spawn(async move {
            let mut msgs = messages_for_task.lock().await;
            run_query_loop(&mut msgs, loop_config, tx).await;
        });

        self.adopt_pending_messages(messages_shared);

        rx
    }
}

/// A no-op progress sender for use in the query loop when no progress reporting is needed.
pub struct NoopProgressSender;

#[async_trait::async_trait]
impl ProgressSender for NoopProgressSender {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

/// Configuration extracted from QueryEngine for the spawned query loop task.
#[derive(Clone)]
pub struct QueryLoopConfig {
    pub api_client: Arc<UnifiedClient>,
    pub tools: Vec<Arc<dyn Tool>>,
    /// Deferred tools activated for THIS query (registry names): invoked
    /// tools and tool-search matches carry full schemas for the rest of the
    /// query. Shared by handle so per-call config clones see mutations.
    /// Resets per query — the next query starts from stubs again.
    pub expanded_tools: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    pub model: String,
    pub max_turns: Option<u32>,
    pub cwd: PathBuf,
    pub custom_system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub project_instructions: Option<String>,
    pub git_info: Option<GitInfo>,
    pub thinking_config: ThinkingConfig,
    pub abort_rx: watch::Receiver<bool>,
    pub session_id: Option<String>,
    pub fallback_models: Vec<String>,
    pub max_retries_per_model: u32,
    /// Tracks input-token usage for auto-compaction decisions.
    pub token_counter: Arc<tokio::sync::Mutex<crate::engine::token_counter::TokenCounter>>,
    /// For sub-agents: the turn_id of the parent agent's current turn.
    pub parent_turn_id: Option<u32>,
    /// For sub-agents: a short label describing the task (shown in CLI).
    pub agent_label: Option<String>,
    /// Team run id for team sub-agents (#382) — trajectory attribution.
    pub team_id: Option<String>,
    /// Background task id for background-task agents (#382).
    pub task_id: Option<String>,
    /// Session memory (cloned Arc for the spawned task).
    pub session_memory: Option<Arc<SessionMemory>>,
    /// Consecutive compact failures — shared with the engine for circuit breaker.
    pub compact_fail_count: usize,
    /// Recent messages snapshot for rules path-matching (refreshed each turn).
    pub recent_messages_for_rules: Vec<Message>,
    /// Shared file cache for reducing redundant file reads.
    pub file_cache: Option<Arc<tokio::sync::Mutex<crate::engine::file_cache::FileCache>>>,
    /// Tool result store for persisting large outputs to disk.
    pub tool_result_store: Option<Arc<crate::engine::tool_result_store::ToolResultStore>>,
    /// Pre-computed budget status from submit_message_with_attachments (first turn only).
    pub initial_budget: Option<(BudgetStatus, u64)>,
    /// Cached rule files (loaded once, filtered in-memory per turn).
    pub cached_rules_raw: Vec<CachedRule>,
    /// Adaptive compact tracker — learns optimal keep_recent from history.
    pub adaptive_compact: AdaptiveCompactTracker,
    /// Tool health tracker — accumulates success/failure rates across the
    /// daemon's queries and drives dispatch-time availability checks.
    pub tool_health: Arc<crate::engine::tool_health::ToolHealthTracker>,
    /// Interactive permission gate + manager (cloned from the engine config).
    pub permission: Option<crate::permissions::PermissionBridge>,
    /// Model context window (tokens) — propagated to ToolContext for sub-agents.
    pub context_window: u64,
    /// Auto-compact threshold ratio — propagated to ToolContext for sub-agents.
    pub auto_compact_threshold_ratio: f64,
    /// Per-query cost ceiling (USD). When the current query's accumulated
    /// cost reaches it, the model gets one grace call and is then stopped.
    pub max_budget_usd: Option<f64>,
    /// Per-query token ceiling (input + output). None = unlimited.
    pub max_tokens_budget: Option<u64>,
    /// Output token cap sent with each model request (default 16_384).
    pub max_tokens: u32,
    /// Micro-compact thresholds for clearing old large tool results.
    pub micro_compact: MicroCompactConfig,
    /// Local telemetry recorder (cloned from the engine config).
    pub telemetry: Option<Arc<crate::engine::telemetry::collector::TelemetryCollector>>,
    /// Evolution engine for trajectory recording.
    pub evolution: Option<Arc<crate::engine::evolution::EvolutionEngine>>,
    /// Custom sessions directory for transcripts and index persistence.
    pub sessions_dir: Option<PathBuf>,
    /// Ceiling timeout for streaming model API calls in seconds (default 300).
    pub api_timeout_secs: u64,
}

impl QueryLoopConfig {
    pub(crate) fn is_aborted(&self) -> bool {
        *self.abort_rx.borrow()
    }
}

/// The core query loop that calls the LLM, processes tool uses, and loops until done.
///
/// Estimate the token count for a slice of messages.
///
/// Uses a simple heuristic: ~4 characters per token.
pub fn estimate_tokens(messages: &[Message]) -> u64 {
    let total_chars: usize = messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::User { message, .. } => serde_json::to_string(&message.content)
                .unwrap_or_default()
                .len(),
            MessageContent::Assistant { message, .. } => message
                .content
                .iter()
                .map(|block| match block {
                    ContentBlock::Text { text } => text.len(),
                    ContentBlock::ToolUse { input, .. } => {
                        serde_json::to_string(input).unwrap_or_default().len()
                    }
                    // reasoning_details ride the same block since
                    // #1068/#1079 and are persisted/replayed verbatim:
                    // their serialized size counts (#1075), or
                    // encrypted payloads undercount against budget
                    // and compaction heuristics. When details carry
                    // readable text, that text is ALSO in `thinking`
                    // (ingest emits both), but replay sends only the
                    // details — counting both would double-count the
                    // reasoning and trigger premature compaction.
                    ContentBlock::Thinking {
                        thinking,
                        reasoning_details,
                        signature: _,
                    } => match reasoning_details.as_ref() {
                        Some(details)
                            if details
                                .as_array()
                                .is_some_and(|entries| !entries.is_empty()) =>
                        {
                            serde_json::to_string(details).unwrap_or_default().len()
                        }
                        _ => thinking.len(),
                    },
                    ContentBlock::Image { source } => source.data.len(),
                    ContentBlock::Document { source } => source.data.len(),
                })
                .sum(),
            MessageContent::System { content, .. } => content.len(),
            MessageContent::Progress { data, .. } => {
                serde_json::to_string(data).unwrap_or_default().len()
            }
        })
        .sum();
    (total_chars as u64) / 4
}

/// Estimate the token count for a string.
///
/// Uses a simple heuristic: ~4 characters per token.
pub fn estimate_tokens_str(s: &str) -> u64 {
    (s.len() as u64) / 4
}

/// Verbatim head kept per embedded block in `format_messages_for_summary`.
/// Tool results dominate a session's byte volume but carry little summary
/// signal beyond their head — the command, the error, the key literal.
const SUMMARY_BLOCK_CHAR_BUDGET: usize = 400;

/// Head of `text` ending at a char boundary, with an elision marker.
fn truncate_with_marker(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_string();
    }
    let mut end = max_chars;
    while !text.is_char_boundary(end) {
        end += 1;
    }
    format!("{} [...{} chars elided]", &text[..end], text.len() - end)
}

/// Render a JSON value for summarizer input: text is kept verbatim up to
/// `max_chars`, tool-result payloads are unwrapped from their envelope, and
/// everything oversized gets a head + elision marker instead of being
/// inlined in full (raw tool JSON used to crowd out the conversation).
fn elide_for_summary(value: &Value, max_chars: usize) -> String {
    match value {
        Value::String(s) => truncate_with_marker(s, max_chars),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| elide_for_summary(block, max_chars))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            match map.get("type").and_then(|t| t.as_str()) {
                Some("tool_result") => {
                    if let Some(inner) = map.get("content") {
                        return elide_for_summary(inner, max_chars);
                    }
                }
                Some("text") => {
                    if let Some(inner) = map.get("text").and_then(|t| t.as_str()) {
                        return truncate_with_marker(inner, max_chars);
                    }
                }
                _ => {}
            }
            let compact = serde_json::to_string(value).unwrap_or_default();
            truncate_with_marker(&compact, max_chars)
        }
        other => {
            let compact = serde_json::to_string(other).unwrap_or_default();
            truncate_with_marker(&compact, max_chars)
        }
    }
}

/// Format messages into a human-readable string for summarisation.
pub fn format_messages_for_summary(messages: &[Message]) -> String {
    messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::User { message, .. } => {
                let text = match &message.content {
                    Value::String(s) => s.clone(),
                    other => elide_for_summary(other, SUMMARY_BLOCK_CHAR_BUDGET),
                };
                format!("User: {}", text)
            }
            MessageContent::Assistant { message, .. } => {
                let text: String = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("Assistant: {}", text)
            }
            MessageContent::System { content, .. } => {
                format!("System: {}", content)
            }
            MessageContent::Progress { .. } => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::protocol::ApiClientConfig;
    use crate::models::message::{ApiAssistantMessage, ContentBlock};
    use serde_json::json;

    fn make_config() -> QueryEngineConfig {
        let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        }));
        QueryEngineConfig {
            cwd: PathBuf::from("/tmp"),
            tool_registry: None,
            tools: vec![],
            excluded_tools: vec![],
            api_client,
            model: "claude-sonnet-4-20250514".to_string(),
            thinking_config: ThinkingConfig::Disabled,
            max_turns: None,
            max_budget_usd: None,
            custom_system_prompt: None,
            append_system_prompt: None,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 2,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            max_tokens: 16_384,
            max_tokens_budget: None,
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            services: EngineServices {
                // #1098: hermetic construction — never read the real
                // ~/.kervan/AGENTS.md from engine-construction tests.
                project_instructions_loader: Some(Arc::new(|_| None)),
                ..EngineServices::default()
            },
            micro_compact: MicroCompactConfig::default(),
            api_timeout_secs: 300,
        }
    }

    // --- QueryEngine construction tests ---

    #[test]
    fn test_new_engine_has_empty_messages() {
        let engine = QueryEngine::new(make_config());
        assert!(engine.get_messages().is_empty());
    }

    #[test]
    fn test_new_engine_has_zero_usage() {
        let engine = QueryEngine::new(make_config());
        let usage = engine.get_usage();
        assert_eq!(usage.input_tokens, 0);
        assert_eq!(usage.output_tokens, 0);
        assert!(usage.cache_creation_input_tokens.is_none());
        assert!(usage.cache_read_input_tokens.is_none());
    }

    #[test]
    fn test_new_engine_not_aborted() {
        let engine = QueryEngine::new(make_config());
        assert!(!engine.is_aborted());
    }

    // --- Abort tests ---

    #[test]
    fn test_abort_sets_flag() {
        let engine = QueryEngine::new(make_config());
        assert!(!engine.is_aborted());
        engine.abort();
        assert!(engine.is_aborted());
    }

    #[test]
    fn test_abort_is_idempotent() {
        let engine = QueryEngine::new(make_config());
        engine.abort();
        engine.abort();
        assert!(engine.is_aborted());
    }

    // --- EMPTY_USAGE constant test ---

    #[test]
    fn test_empty_usage_constant() {
        assert_eq!(EMPTY_USAGE.input_tokens, 0);
        assert_eq!(EMPTY_USAGE.output_tokens, 0);
        assert!(EMPTY_USAGE.cache_creation_input_tokens.is_none());
        assert!(EMPTY_USAGE.cache_read_input_tokens.is_none());
    }

    // --- EngineEvent serialization tests ---

    #[test]
    fn test_serialize_assistant_chunk() {
        let event = EngineEvent::AssistantChunk {
            content: "Hello".to_string(),
            tool_use_id: None,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "assistant_chunk");
        assert_eq!(json["content"], "Hello");
        assert!(json.get("tool_use_id").is_none());
    }

    #[test]
    fn test_serialize_assistant_chunk_with_tool_use_id() {
        let event = EngineEvent::AssistantChunk {
            content: "data".to_string(),
            tool_use_id: Some("tu_123".to_string()),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "assistant_chunk");
        assert_eq!(json["tool_use_id"], "tu_123");
    }

    #[test]
    fn test_serialize_tool_use() {
        let event = EngineEvent::ToolUse {
            tool_name: "Bash".to_string(),
            input: json!({"command": "ls"}),
            tool_use_id: "tu_1".to_string(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "tool_use");
        assert_eq!(json["tool_name"], "Bash");
        assert_eq!(json["input"]["command"], "ls");
        assert_eq!(json["tool_use_id"], "tu_1");
    }

    #[test]
    fn test_serialize_tool_result() {
        let event = EngineEvent::ToolResult {
            tool_use_id: "tu_1".to_string(),
            output: json!({"stdout": "file.txt"}),
            is_error: false,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "tool_result");
        assert_eq!(json["tool_use_id"], "tu_1");
        assert!(!json["is_error"].as_bool().unwrap());
    }

    #[test]
    fn test_serialize_permission_request() {
        let event = EngineEvent::PermissionRequest {
            tool_name: "FileWrite".to_string(),
            input: json!({"path": "/tmp/test.txt"}),
            tool_use_id: "tu_2".to_string(),
            ask_timeout_secs: 300,
            target_path: None,
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "permission_request");
        assert_eq!(json["tool_name"], "FileWrite");
        assert_eq!(json["ask_timeout_secs"], 300);
    }

    #[test]
    fn test_serialize_progress() {
        let event = EngineEvent::Progress {
            tool_use_id: "tu_3".to_string(),
            data: json!({"percent": 50}),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "progress");
        assert_eq!(json["data"]["percent"], 50);
    }

    #[test]
    fn test_serialize_state_update() {
        let event = EngineEvent::StateUpdate {
            patch: json!({"path": "/tasks/b12345678", "op": "replace", "value": "running"}),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "state_update");
    }

    #[test]
    fn test_serialize_result_event() {
        let event = EngineEvent::Result(QueryResult {
            error: None,
            status: QueryStatus::Complete,
            text: Some("Done!".to_string()),
            stop_reason: Some("end_turn".to_string()),
            total_cost_usd: 0.005,
            usage: EMPTY_USAGE,
            num_turns: 3,
            duration_ms: 1500,
        });
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "result");
        assert_eq!(json["status"], "complete");
        assert_eq!(json["text"], "Done!");
        assert_eq!(json["num_turns"], 3);
    }

    #[test]
    fn test_serialize_error_event() {
        let event = EngineEvent::Error(EngineError {
            code: "api_error".to_string(),
            message: "Rate limited".to_string(),
            details: None,
        });
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "error");
        assert_eq!(json["code"], "api_error");
        assert_eq!(json["message"], "Rate limited");
        assert!(json.get("details").is_none());
    }

    // --- EngineEvent deserialization round-trip tests ---

    #[test]
    fn test_engine_event_roundtrip_tool_use() {
        let event = EngineEvent::ToolUse {
            tool_name: "Bash".to_string(),
            input: json!({"command": "echo hello"}),
            tool_use_id: "tu_rt".to_string(),
        };
        let json_str = serde_json::to_string(&event).unwrap();
        let deserialized: EngineEvent = serde_json::from_str(&json_str).unwrap();
        match deserialized {
            EngineEvent::ToolUse {
                tool_name,
                tool_use_id,
                ..
            } => {
                assert_eq!(tool_name, "Bash");
                assert_eq!(tool_use_id, "tu_rt");
            }
            _ => panic!("Expected ToolUse"),
        }
    }

    // --- QueryStatus tests ---

    #[test]
    fn test_query_status_serialization() {
        assert_eq!(
            serde_json::to_value(QueryStatus::Complete).unwrap(),
            json!("complete")
        );
        assert_eq!(
            serde_json::to_value(QueryStatus::MaxTurns).unwrap(),
            json!("max_turns")
        );
        assert_eq!(
            serde_json::to_value(QueryStatus::Aborted).unwrap(),
            json!("aborted")
        );
        assert_eq!(
            serde_json::to_value(QueryStatus::Error).unwrap(),
            json!("error")
        );
    }

    #[test]
    fn test_query_status_equality() {
        assert_eq!(QueryStatus::Complete, QueryStatus::Complete);
        assert_ne!(QueryStatus::Complete, QueryStatus::Error);
    }

    // --- ThinkingConfig tests ---

    #[test]
    fn test_thinking_config_serialization() {
        let disabled = ThinkingConfig::Disabled;
        let json = serde_json::to_value(&disabled).unwrap();
        assert_eq!(json["mode"], "disabled");

        let adaptive = ThinkingConfig::Adaptive;
        let json = serde_json::to_value(&adaptive).unwrap();
        assert_eq!(json["mode"], "adaptive");

        let enabled = ThinkingConfig::Enabled {
            budget_tokens: 1024,
        };
        let json = serde_json::to_value(&enabled).unwrap();
        assert_eq!(json["mode"], "enabled");
        assert_eq!(json["budget_tokens"], 1024);
    }

    #[test]
    fn test_thinking_config_roundtrip() {
        let enabled = ThinkingConfig::Enabled {
            budget_tokens: 2048,
        };
        let json_str = serde_json::to_string(&enabled).unwrap();
        let deserialized: ThinkingConfig = serde_json::from_str(&json_str).unwrap();
        match deserialized {
            ThinkingConfig::Enabled { budget_tokens } => assert_eq!(budget_tokens, 2048),
            _ => panic!("Expected Enabled"),
        }
    }

    // --- QueryResult optional field tests ---

    #[test]
    fn test_query_result_without_optional_fields() {
        let result = QueryResult {
            error: None,
            status: QueryStatus::Aborted,
            text: None,
            stop_reason: None,
            total_cost_usd: 0.0,
            usage: EMPTY_USAGE,
            num_turns: 0,
            duration_ms: 0,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert!(json.get("text").is_none());
        assert!(json.get("stop_reason").is_none());
    }

    // --- Helper function tests ---

    #[test]
    fn test_extract_tool_uses_empty() {
        let blocks: Vec<ContentBlock> = vec![];
        let result = extract_tool_uses(&blocks);
        assert!(result.is_empty());
    }

    #[test]
    fn test_extract_tool_uses_text_only() {
        let blocks = vec![ContentBlock::Text {
            text: "Hello world".to_string(),
        }];
        let result = extract_tool_uses(&blocks);
        assert!(result.is_empty());
    }

    #[test]
    fn test_extract_tool_uses_with_tools() {
        let blocks = vec![
            ContentBlock::Text {
                text: "Let me run that.".to_string(),
            },
            ContentBlock::ToolUse {
                id: "tu_1".to_string(),
                name: "Bash".to_string(),
                input: json!({"command": "ls"}),
            },
            ContentBlock::ToolUse {
                id: "tu_2".to_string(),
                name: "FileRead".to_string(),
                input: json!({"path": "/tmp/test.txt"}),
            },
        ];
        let result = extract_tool_uses(&blocks);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].id, "tu_1");
        assert_eq!(result[0].name, "Bash");
        assert_eq!(result[1].id, "tu_2");
        assert_eq!(result[1].name, "FileRead");
    }

    #[test]
    fn test_extract_text_empty() {
        let blocks: Vec<ContentBlock> = vec![];
        assert!(extract_text(&blocks).is_none());
    }

    #[test]
    fn test_extract_text_single() {
        let blocks = vec![ContentBlock::Text {
            text: "Hello".to_string(),
        }];
        assert_eq!(extract_text(&blocks), Some("Hello".to_string()));
    }

    #[test]
    fn test_extract_text_multiple() {
        let blocks = vec![
            ContentBlock::Text {
                text: "Hello ".to_string(),
            },
            ContentBlock::ToolUse {
                id: "tu_1".to_string(),
                name: "Bash".to_string(),
                input: json!({}),
            },
            ContentBlock::Text {
                text: "world".to_string(),
            },
        ];
        assert_eq!(extract_text(&blocks), Some("Hello world".to_string()));
    }

    #[test]
    fn test_extract_text_tool_only() {
        let blocks = vec![ContentBlock::ToolUse {
            id: "tu_1".to_string(),
            name: "Bash".to_string(),
            input: json!({}),
        }];
        assert!(extract_text(&blocks).is_none());
    }

    #[test]
    fn test_accumulate_usage_basic() {
        let mut total = EMPTY_USAGE;
        let delta = json!({"input_tokens": 100, "output_tokens": 50});
        accumulate_usage(&mut total, &delta);
        assert_eq!(total.input_tokens, 100);
        assert_eq!(total.output_tokens, 50);
    }

    #[test]
    fn test_accumulate_usage_multiple() {
        let mut total = EMPTY_USAGE;
        accumulate_usage(
            &mut total,
            &json!({"input_tokens": 100, "output_tokens": 50}),
        );
        accumulate_usage(
            &mut total,
            &json!({"input_tokens": 200, "output_tokens": 30}),
        );
        assert_eq!(total.input_tokens, 300);
        assert_eq!(total.output_tokens, 80);
    }

    #[test]
    fn test_accumulate_usage_with_cache() {
        let mut total = EMPTY_USAGE;
        accumulate_usage(
            &mut total,
            &json!({
                "input_tokens": 10,
                "output_tokens": 5,
                "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 30
            }),
        );
        assert_eq!(total.input_tokens, 10);
        assert_eq!(total.output_tokens, 5);
        assert_eq!(total.cache_creation_input_tokens, Some(20));
        assert_eq!(total.cache_read_input_tokens, Some(30));
    }

    #[test]
    fn test_accumulate_usage_empty_delta() {
        let mut total = EMPTY_USAGE;
        accumulate_usage(&mut total, &json!({}));
        assert_eq!(total.input_tokens, 0);
        assert_eq!(total.output_tokens, 0);
    }

    #[test]
    fn test_build_tool_result_message() {
        use crate::tools::executor::ToolExecutionResult;
        let results = vec![
            ToolExecutionResult::normal(
                "tu_1".to_string(),
                "Bash".to_string(),
                json!({"stdout": "hello"}),
                false,
            ),
            ToolExecutionResult::normal(
                "tu_2".to_string(),
                "FileRead".to_string(),
                json!("Permission denied"),
                true,
            ),
        ];
        let msg = build_tool_result_message(&results);
        match &msg.content {
            MessageContent::User { message, .. } => {
                assert_eq!(message.role, "user");
                let content = message.content.as_array().unwrap();
                assert_eq!(content.len(), 2);
                assert_eq!(content[0]["tool_use_id"], "tu_1");
                assert!(!content[0]["is_error"].as_bool().unwrap());
                assert_eq!(content[1]["tool_use_id"], "tu_2");
                assert!(content[1]["is_error"].as_bool().unwrap());
            }
            _ => panic!("Expected User message"),
        }
    }

    #[test]
    fn test_build_system_prompt_default() {
        let config = make_loop_config("test");
        let system = build_system_prompt(&config);
        assert!(system.is_some());
        let blocks = system.unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0]["text"]
            .as_str()
            .unwrap()
            .contains("helpful AI coding assistant"));
    }

    #[test]
    fn test_build_system_prompt_custom() {
        let config = QueryLoopConfig {
            custom_system_prompt: Some("You are a Rust expert.".to_string()),
            append_system_prompt: Some("Be concise.".to_string()),
            ..make_loop_config("test")
        };
        let system = build_system_prompt(&config);
        assert!(system.is_some());
        let text = system.unwrap()[0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("Rust expert"));
        assert!(text.contains("Be concise"));
    }

    #[test]
    fn test_build_api_request_basic() {
        let config = make_loop_config("claude-sonnet-4-20250514");
        let messages = vec![Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("Hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }];
        let request = build_api_request(&messages, &config);
        assert_eq!(request.model, "claude-sonnet-4-20250514");
        assert!(request.stream);
        assert_eq!(request.messages.len(), 1);
        assert!(request.tools.is_none());
        assert!(request.system.is_some());
    }

    #[test]
    fn test_noop_progress_sender() {
        // Just verify it compiles and can be used
        let _sender = NoopProgressSender;
    }

    // --- load_project_instructions tests ---

    /// Hermetic trio-only load: no user-level `~/.kervan/AGENTS.md`, so the
    /// tests never depend on the developer's real state root (#1092).
    fn load_trio_instructions(dir: &std::path::Path) -> Option<String> {
        load_project_instructions_with_caps_in(
            dir,
            None,
            crate::config::project_instructions_max_file_bytes(),
            crate::config::project_instructions_max_total_bytes(),
        )
    }

    #[test]
    fn test_load_project_instructions_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let result = load_trio_instructions(dir.path());
        assert!(result.is_none());
    }

    #[test]
    fn test_load_project_instructions_kervan_dir_file() {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), "Use Rust conventions").unwrap();
        let result = load_trio_instructions(dir.path()).unwrap();
        assert!(result.contains("## .kervan/KERVAN.md"));
        assert!(result.contains("Use Rust conventions"));
    }

    #[test]
    fn test_load_project_instructions_root_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "Root instructions").unwrap();
        let result = load_trio_instructions(dir.path()).unwrap();
        assert!(result.contains("## KERVAN.md"));
        assert!(result.contains("Root instructions"));
    }

    #[test]
    fn test_load_project_instructions_agents_md() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Architecture guidelines").unwrap();
        let result = load_trio_instructions(dir.path()).unwrap();
        assert!(result.contains("## AGENTS.md"));
        assert!(result.contains("Architecture guidelines"));
    }

    #[test]
    fn test_load_project_instructions_priority() {
        // Both .kervan/KERVAN.md and KERVAN.md are loaded without shadowing (#508)
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), "Priority content").unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "Fallback content").unwrap();
        let result = load_trio_instructions(dir.path()).unwrap();
        assert!(result.contains("Priority content"));
        assert!(result.contains("Fallback content"));
        assert!(result.contains("## .kervan/KERVAN.md"));
        assert!(result.contains("## KERVAN.md"));
    }

    #[test]
    fn test_load_project_instructions_empty_file_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        // Empty file in .kervan/ should be skipped
        std::fs::write(kervan_dir.join("KERVAN.md"), "").unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "Fallback content").unwrap();
        let result = load_trio_instructions(dir.path()).unwrap();
        assert!(result.contains("Fallback content"));
        assert!(!result.contains(".kervan/KERVAN.md"));
    }

    #[test]
    fn test_load_project_instructions_whitespace_only_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "   \n  \t  ").unwrap();
        let result = load_trio_instructions(dir.path());
        assert!(result.is_none());
    }

    #[test]
    fn test_load_project_instructions_both_empty() {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), "").unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "  ").unwrap();
        let result = load_trio_instructions(dir.path());
        assert!(result.is_none());
    }

    #[test]
    fn test_load_project_instructions_truncates_at_multibyte_char_boundary() {
        let dir = tempfile::tempdir().unwrap();
        // Place a 3-byte character so it straddles byte 32768 (the 32 KiB
        // cap): 32767 ASCII bytes, then '€' starting at byte 32767.
        let mut content = "a".repeat(32 * 1024 - 1);
        content.push('€');
        content.push_str("tail after boundary");
        let total = content.len();
        std::fs::write(dir.path().join("AGENTS.md"), &content).unwrap();

        // Pin the per-file cap at 32 KiB and give the total budget headroom so
        // this test keeps exercising the per-file UTF-8 boundary (issue #548).
        let result = load_project_instructions_with_caps_in(dir.path(), None, 32 * 1024, 64 * 1024)
            .expect("instructions load");
        assert!(result.contains(&format!("## AGENTS.md ({} bytes", total)));
        assert!(result.contains(&format!(
            "[WARNING: Truncated at {} bytes (total was {} bytes). Edit file to shorten.]",
            32 * 1024 - 1,
            total
        )));
        // The straddling character and everything after it were cut off.
        assert!(!result.contains('€'));
        assert!(!result.contains("tail after boundary"));
    }

    // Regression (issue #548 / #560): the total budget is spent in deterministic
    // order (AGENTS.md → .kervan/KERVAN.md → KERVAN.md); later files are the
    // first to be truncated, and the FULL block (header + body + warning) is
    // charged against the cap so the injected string never exceeds it.
    #[test]
    fn test_instruction_total_budget_truncates_later_files() {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "A".repeat(100)).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), "B".repeat(100)).unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "C".repeat(100)).unwrap();

        let cap = 300;
        let result = load_project_instructions_with_caps_in(dir.path(), None, 1000, cap)
            .expect("instructions load");
        assert!(
            result.len() <= cap,
            "injected instructions exceed cap: {result}"
        );
        assert!(result.contains("## AGENTS.md (100 bytes"));
        assert!(result.contains("## .kervan/KERVAN.md (100 bytes"));
        // The last file ran out of budget and was dropped entirely.
        assert!(
            !result.contains("## KERVAN.md"),
            "later file must be cut first"
        );
        // The middle file was cut mid-body and shows the visible warning.
        assert!(
            result.matches("[WARNING: Truncated").count() >= 1,
            "truncated file must show a visible warning: {result}"
        );
    }

    // Regression (issue #560): with three oversized files and a total cap
    // smaller than a full block, the rendered string must never exceed the cap.
    #[test]
    fn test_instruction_total_budget_never_exceeds_cap() {
        let dir = tempfile::tempdir().unwrap();
        let kervan_dir = dir.path().join(".kervan");
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "A".repeat(100)).unwrap();
        std::fs::write(kervan_dir.join("KERVAN.md"), "B".repeat(100)).unwrap();
        std::fs::write(dir.path().join("KERVAN.md"), "C".repeat(100)).unwrap();

        let cap = 100;
        let result = load_project_instructions_with_caps_in(dir.path(), None, 1000, cap)
            .expect("instructions load");
        assert!(
            result.len() <= cap,
            "injected instructions exceed the {cap}-byte cap: {} bytes",
            result.len()
        );
        // The first file wins the budget; the other two are dropped.
        assert!(result.contains("## AGENTS.md (100 bytes"));
        assert!(!result.contains("## .kervan/KERVAN.md"));
        assert!(!result.contains("## KERVAN.md"));
    }

    // Issue #560: a dropped file leaves a visible marker when the marker fits,
    // so the model knows the file exists; it is omitted only when even that
    // would overshoot the budget.
    #[test]
    fn instruction_omission_marker_respects_remaining_budget() {
        use crate::engine::api_builder::omission_marker;
        let marker = omission_marker("AGENTS.md", 64).expect("marker must fit in 64 bytes");
        assert!(marker.contains("AGENTS.md") && marker.contains("omitted"));
        assert!(omission_marker("AGENTS.md", 8).is_none());
    }

    // Regression (issue #548): a file far above the cap is read with a bounded
    // take(), so content beyond the cap never reaches the injected instructions.
    #[test]
    fn test_instruction_oversized_file_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let content = format!("{}{}", "x".repeat(64 * 1024), "SENTINEL_AFTER_CAP");
        std::fs::write(dir.path().join("AGENTS.md"), &content).unwrap();

        let result = load_project_instructions_with_caps_in(dir.path(), None, 1024, 1024)
            .expect("instructions load");
        assert!(!result.contains("SENTINEL_AFTER_CAP"));
        assert!(result.contains(&format!("(total was {} bytes)", content.len())));
    }

    #[test]
    fn test_default_instruction_caps() {
        assert_eq!(
            crate::config::default_project_instructions_max_total_bytes(),
            16 * 1024
        );
        assert_eq!(
            crate::config::default_project_instructions_max_file_bytes(),
            32 * 1024
        );
    }

    // Issue #1092: the user-level ~/.kervan/AGENTS.md is the global layer —
    // it loads BEFORE the project trio, so the project files (arriving
    // later) win conflicts and are the first to be trimmed under budget.
    #[test]
    fn test_user_level_agents_md_loads_before_project_trio() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("AGENTS.md"), "GLOBAL_RULE_1092").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "PROJECT_RULE_1092").unwrap();

        let result = load_project_instructions_with_caps_in(
            dir.path(),
            Some(&home.path().join("AGENTS.md")),
            32 * 1024,
            64 * 1024,
        )
        .expect("instructions load");
        let global_at = result.find("GLOBAL_RULE_1092").expect("global file loaded");
        let project_at = result
            .find("PROJECT_RULE_1092")
            .expect("project file loaded");
        assert!(
            global_at < project_at,
            "global layer must load first: {result}"
        );
        assert!(result.contains("## ~/.kervan/AGENTS.md"));
    }

    #[test]
    fn test_user_level_agents_md_absent_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "PROJECT_RULE_1092").unwrap();
        let result = load_project_instructions_with_caps_in(dir.path(), None, 32 * 1024, 64 * 1024)
            .expect("instructions load");
        assert!(!result.contains("~/.kervan/AGENTS.md"));
    }

    #[test]
    fn test_user_level_agents_md_same_path_as_project_is_not_duplicated() {
        // KERVAN_HOME=<project>: the global candidate IS the project file —
        // inline it once under the project label, never twice.
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("AGENTS.md");
        std::fs::write(&agents, "SAME_FILE_1092").unwrap();

        let result =
            load_project_instructions_with_caps_in(dir.path(), Some(&agents), 32 * 1024, 64 * 1024)
                .expect("instructions load");
        assert!(!result.contains("~/.kervan/AGENTS.md"));
        assert_eq!(result.matches("SAME_FILE_1092").count(), 1);
    }

    #[test]
    fn test_user_level_agents_md_loads_through_production_wrapper() {
        // The production entry resolves the global candidate from the state
        // root: `home_opt()` is the root DIRECTORY and the candidate is the
        // AGENTS.md inside it — handing the directory to the loader made
        // the global layer silently never load (all _in-seam tests above
        // inject a file path and cannot see that).
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "WRAPPER_GLOBAL_1092").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "WRAPPER_PROJECT_1092").unwrap();

        let _env = crate::brand_home::test_env::HomeEnv::new(None, Some(root.path()));
        let result = load_project_instructions_with_caps(dir.path(), 32 * 1024, 64 * 1024)
            .expect("instructions load through the production wrapper");
        assert!(
            result.contains("WRAPPER_GLOBAL_1092"),
            "global layer must load via home_opt(): {result}"
        );
        assert!(result.contains("## ~/.kervan/AGENTS.md"));
        assert!(result.contains("WRAPPER_PROJECT_1092"));
    }

    #[cfg(unix)]
    #[test]
    fn test_user_level_agents_md_symlinked_project_path_is_not_duplicated() {
        // KERVAN_HOME reaches the project AGENTS.md through a symlinked
        // directory: lexical comparison misses it and the file would
        // inline twice under two labels.
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join("AGENTS.md");
        std::fs::write(&agents, "SYMLINK_SAME_FILE_1092").unwrap();
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("project-link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();

        let result = load_project_instructions_with_caps_in(
            dir.path(),
            Some(&link.join("AGENTS.md")),
            32 * 1024,
            64 * 1024,
        )
        .expect("instructions load");
        assert!(!result.contains("~/.kervan/AGENTS.md"));
        assert_eq!(result.matches("SYMLINK_SAME_FILE_1092").count(), 1);
    }

    #[test]
    fn test_user_level_agents_md_budget_projects_trim_first() {
        // The 16 KiB default makes the first file able to exhaust everything;
        // pin a small cap instead: the global file spends first, the project
        // trio is what gets truncated — deterministic, global → project.
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("AGENTS.md"), "G".repeat(200)).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "P".repeat(200)).unwrap();

        let result = load_project_instructions_with_caps_in(
            dir.path(),
            Some(&home.path().join("AGENTS.md")),
            1000,
            260,
        )
        .expect("instructions load");
        assert!(result.len() <= 260);
        assert!(
            result.contains("## ~/.kervan/AGENTS.md"),
            "global wins: {result}"
        );
        assert!(
            !result.contains("## AGENTS.md ("),
            "project file must be the one cut: {result}"
        );
    }

    // --- build_system_prompt with project_instructions tests ---

    #[test]
    fn test_build_system_prompt_with_project_instructions() {
        let config = QueryLoopConfig {
            project_instructions: Some("Always use snake_case".to_string()),
            ..make_loop_config("test")
        };
        let system = build_system_prompt(&config);
        assert!(system.is_some());
        let text = system.unwrap()[0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("# Project Instructions"));
        assert!(text.contains("Always use snake_case"));
    }

    #[test]
    fn test_build_system_prompt_no_project_instructions() {
        let config = make_loop_config("test");
        let system = build_system_prompt(&config);
        assert!(system.is_some());
        let text = system.unwrap()[0]["text"].as_str().unwrap().to_string();
        assert!(!text.contains("Project Instructions"));
    }

    // --- Compact helper function tests ---

    /// Helper to create a simple user message for testing.
    fn make_user_msg(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(text.to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    /// Helper to create a simple assistant message for testing.
    fn make_assistant_msg(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::Text {
                        text: text.to_string(),
                    }],
                    stop_reason: Some("end_turn".to_string()),
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        }
    }

    #[tokio::test]
    async fn test_compact_too_few_messages_no_compression() {
        // With <= 4 messages, compact should return tokens_saved=0
        let mut engine = QueryEngine::new(make_config());
        engine.set_messages(vec![make_user_msg("hello"), make_assistant_msg("hi")]);
        let result = engine.compact().await.unwrap();
        assert_eq!(result.tokens_saved, 0);
        assert_eq!(result.summary_tokens, 0);
        // Messages should be unchanged
        assert_eq!(engine.get_messages().len(), 2);
    }

    #[tokio::test]
    async fn test_compact_exactly_four_messages_no_compression() {
        let mut engine = QueryEngine::new(make_config());
        engine.set_messages(vec![
            make_user_msg("msg1"),
            make_assistant_msg("msg2"),
            make_user_msg("msg3"),
            make_assistant_msg("msg4"),
        ]);
        let result = engine.compact().await.unwrap();
        assert_eq!(result.tokens_saved, 0);
        assert_eq!(result.summary_tokens, 0);
        assert_eq!(engine.get_messages().len(), 4);
    }

    #[tokio::test]
    async fn test_compact_zero_messages_no_compression() {
        let mut engine = QueryEngine::new(make_config());
        let result = engine.compact().await.unwrap();
        assert_eq!(result.tokens_saved, 0);
        assert_eq!(result.summary_tokens, 0);
        assert_eq!(engine.get_messages().len(), 0);
    }

    #[test]
    fn test_estimate_tokens_empty() {
        let messages: Vec<Message> = vec![];
        assert_eq!(estimate_tokens(&messages), 0);
    }

    #[test]
    fn test_estimate_tokens_user_message() {
        // "hello world" = 11 chars → 11/4 = 2 tokens (integer division)
        let messages = vec![make_user_msg("hello world")];
        let tokens = estimate_tokens(&messages);
        // The serialized form includes quotes: "\"hello world\"" = 13 chars → 3 tokens
        assert!(tokens > 0);
    }

    /// (#1075) A Thinking block's `reasoning_details` count toward the
    /// estimate: encrypted payloads are persisted and replayed
    /// verbatim, so excluding them undercounts budget/compaction.
    #[test]
    fn test_estimate_tokens_counts_reasoning_details() {
        let details = json!([{"type": "reasoning.encrypted", "data": "x".repeat(400)}]);
        let details_len = serde_json::to_string(&details).unwrap().len();
        let make = |reasoning_details: Option<serde_json::Value>| {
            vec![Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: vec![ContentBlock::Thinking {
                            thinking: "abcd".to_string(),
                            reasoning_details,
                            signature: None,
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            }]
        };
        let bare = estimate_tokens(&make(None));
        let with_details = estimate_tokens(&make(Some(details)));
        assert_eq!(bare, 1, "4 thinking chars / 4");
        assert_eq!(
            with_details,
            (details_len as u64) / 4,
            "serialized reasoning_details are counted without the mirrored thinking"
        );
        assert!(with_details > bare);
    }

    /// (#1080 review) Readable reasoning_details duplicate `thinking`:
    /// ingest mirrors the readable text into both fields, but replay
    /// sends only the details, so the estimate must not count the copy.
    #[test]
    fn test_estimate_tokens_readable_details_do_not_double_count() {
        let text = "x".repeat(400);
        let details = json!([{"type": "reasoning.text", "text": text}]);
        let details_len = serde_json::to_string(&details).unwrap().len();
        let make = |reasoning_details: Option<serde_json::Value>, thinking: &str| {
            vec![Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::Assistant {
                    message: ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: vec![ContentBlock::Thinking {
                            thinking: thinking.to_string(),
                            reasoning_details,
                            signature: None,
                        }],
                        stop_reason: None,
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            }]
        };
        let mirrored = estimate_tokens(&make(Some(details.clone()), &text));
        let no_thinking = estimate_tokens(&make(Some(details), ""));
        assert_eq!(
            mirrored, no_thinking,
            "thinking duplicate must not be counted"
        );
        assert_eq!(mirrored, (details_len as u64) / 4);
    }

    #[test]
    fn test_estimate_tokens_str_basic() {
        assert_eq!(estimate_tokens_str(""), 0);
        assert_eq!(estimate_tokens_str("abcd"), 1);
        assert_eq!(estimate_tokens_str("abcdefgh"), 2);
    }

    #[test]
    fn test_format_messages_for_summary_empty() {
        let messages: Vec<Message> = vec![];
        let result = format_messages_for_summary(&messages);
        assert!(result.is_empty());
    }

    #[test]
    fn test_format_messages_for_summary_user_and_assistant() {
        let messages = vec![
            make_user_msg("What is Rust?"),
            make_assistant_msg("Rust is a systems programming language."),
        ];
        let result = format_messages_for_summary(&messages);
        assert!(result.contains("User: What is Rust?"));
        assert!(result.contains("Assistant: Rust is a systems programming language."));
    }

    #[test]
    fn test_format_messages_for_summary_system_message() {
        let messages = vec![Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::System {
                subtype: crate::models::message::SystemSubtype::LocalCommand,
                content: "System event occurred".to_string(),
            },
        }];
        let result = format_messages_for_summary(&messages);
        assert!(result.contains("System: System event occurred"));
    }

    #[test]
    fn test_elide_for_summary_truncates_long_strings() {
        let long = "x".repeat(1000);
        let out = truncate_with_marker(&long, 100);
        assert!(out.starts_with(&"x".repeat(100)));
        assert!(out.contains("[...900 chars elided]"));
        // Short strings pass through untouched.
        assert_eq!(truncate_with_marker("short", 100), "short");
    }

    #[test]
    fn test_format_messages_for_summary_elides_large_tool_results() {
        let big_output = "E".repeat(5000);
        let secret_tail = "FINAL-CONFIG-LITERAL-9876";
        let tool_result = json!([
            { "type": "tool_result", "tool_use_id": "tu_1", "content": [
                { "type": "text", "text": format!("{}{}", big_output, secret_tail) }
            ]}
        ]);
        let messages = vec![Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: tool_result,
                },
                is_meta: false,
                tool_use_result: None,
            },
        }];
        let result = format_messages_for_summary(&messages);
        // Head is kept verbatim, the bulk is elided…
        assert!(result.contains(&"E".repeat(400)));
        assert!(result.contains("chars elided]"));
        // …and the overall size collapses from ~5000 to the block budget.
        assert!(result.len() < 1000);
        // The verbatim tail beyond the budget is dropped (not paraphrased).
        assert!(!result.contains(secret_tail));
    }

    #[test]
    fn test_compact_result_serialization() {
        let result = CompactResult {
            tokens_saved: 1500,
            summary_tokens: 200,
            tokens_before: 2000,
            tokens_after: 500,
        };
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["tokens_saved"], 1500);
        assert_eq!(json["summary_tokens"], 200);
        assert_eq!(json["tokens_before"], 2000);
        assert_eq!(json["tokens_after"], 500);
    }

    #[test]
    fn test_compact_result_deserialization() {
        let json = json!({"tokens_saved": 3000, "summary_tokens": 500, "tokens_before": 4000, "tokens_after": 1000});
        let result: CompactResult = serde_json::from_value(json).unwrap();
        assert_eq!(result.tokens_saved, 3000);
        assert_eq!(result.summary_tokens, 500);
        assert_eq!(result.tokens_before, 4000);
        assert_eq!(result.tokens_after, 1000);
    }

    // --- Thinking config in build_api_request tests ---

    // ── #382: trajectory attribution on the record path ─────────────────

    #[tokio::test]
    async fn record_query_trajectory_stamps_attribution_from_config() {
        let base =
            std::env::temp_dir().join(format!("kervan-traj-attrib-{}", uuid::Uuid::new_v4()));
        let engine = Arc::new(crate::engine::evolution::EvolutionEngine::with_base_dir(
            base.clone(),
        ));
        let mut config = make_loop_config("claude-sonnet-4-20250514");
        config.evolution = Some(Arc::clone(&engine));
        config.session_id = Some("sess-42".to_string());
        config.agent_label = Some("sub-agent:builder".to_string());
        config.team_id = Some("team-7".to_string());
        config.task_id = Some("task-9".to_string());
        config.parent_turn_id = Some(3);

        // One real tool action: #381's zero-tool skip means a run with no
        // tool activity is never written, so attribution can only be observed
        // on a run that actually did something.
        crate::engine::query_loop::record_query_trajectory(
            &config,
            "do the thing",
            vec![crate::engine::evolution::TrajectoryAction {
                tool_name: "Bash".to_string(),
                input_summary: "echo hi".to_string(),
                output_summary: "hi".to_string(),
                is_error: false,
            }],
            crate::engine::evolution::TrajectoryOutcome::Completed {
                final_text_preview: "ok".to_string(),
            },
            12,
            None,
            Default::default(),
        )
        .await;
        let store = base.join("trajectories.jsonl");
        let line = std::fs::read_to_string(&store).unwrap();
        let traj: crate::engine::evolution::Trajectory =
            serde_json::from_str(line.lines().next().expect("one trajectory written")).unwrap();

        assert_eq!(
            traj.schema_version,
            crate::engine::evolution::TRAJECTORY_SCHEMA_VERSION
        );
        assert_eq!(traj.session_id.as_deref(), Some("sess-42"));
        assert_eq!(traj.agent_label.as_deref(), Some("sub-agent:builder"));
        assert_eq!(traj.team_id.as_deref(), Some("team-7"));
        assert_eq!(traj.task_id.as_deref(), Some("task-9"));
        assert_eq!(traj.parent_turn_id, Some(3));
        assert_eq!(traj.user_prompt, "do the thing");
        let _ = std::fs::remove_dir_all(base);
    }

    fn make_loop_config(model: &str) -> QueryLoopConfig {
        let (_abort_tx, abort_rx) = watch::channel(false);
        QueryLoopConfig {
            expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
                api_key: "test".to_string(),
                base_url: None,
                max_retries: None,
                api_path: None,
            })),
            tools: vec![],
            model: model.to_string(),
            max_turns: None,
            cwd: PathBuf::from("/tmp"),
            custom_system_prompt: None,
            append_system_prompt: None,
            project_instructions: None,
            git_info: None,
            thinking_config: ThinkingConfig::Disabled,
            abort_rx,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 2,
            token_counter: Arc::new(tokio::sync::Mutex::new(
                crate::engine::token_counter::TokenCounter::new(200_000, 0.7),
            )),
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            compact_fail_count: 0,
            recent_messages_for_rules: vec![],
            file_cache: None,
            tool_result_store: None,
            initial_budget: None,
            cached_rules_raw: vec![],
            adaptive_compact: AdaptiveCompactTracker::new(),
            tool_health: Arc::new(crate::engine::tool_health::ToolHealthTracker::new()),
            permission: None,
            telemetry: None,
            evolution: None,
            max_budget_usd: None,
            max_tokens_budget: None,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            sessions_dir: None,
            api_timeout_secs: 300,
        }
    }

    fn make_loop_config_with_thinking(thinking_config: ThinkingConfig) -> QueryLoopConfig {
        let mut config = make_loop_config("claude-sonnet-4-20250514");
        config.thinking_config = thinking_config;
        config
    }

    fn make_test_messages() -> Vec<Message> {
        vec![Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("Hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }]
    }

    #[test]
    fn test_build_api_request_thinking_disabled() {
        let config = make_loop_config_with_thinking(ThinkingConfig::Disabled);
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        assert!(
            request.thinking.is_none(),
            "Thinking should be None when disabled"
        );
    }

    #[test]
    fn test_build_api_request_thinking_adaptive() {
        let config = make_loop_config_with_thinking(ThinkingConfig::Adaptive);
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        assert!(
            request.thinking.is_some(),
            "Thinking should be Some when adaptive"
        );
        let thinking = request.thinking.unwrap();
        assert_eq!(thinking["type"], "enabled");
        assert_eq!(thinking["budget_tokens"], 10240);
    }

    #[test]
    fn test_build_api_request_thinking_enabled_default_budget() {
        let config = make_loop_config_with_thinking(ThinkingConfig::Enabled {
            budget_tokens: 10240,
        });
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        assert!(
            request.thinking.is_some(),
            "Thinking should be Some when enabled"
        );
        let thinking = request.thinking.unwrap();
        assert_eq!(thinking["type"], "enabled");
        assert_eq!(thinking["budget_tokens"], 10240);
    }

    #[test]
    fn test_build_api_request_thinking_enabled_custom_budget() {
        let config = make_loop_config_with_thinking(ThinkingConfig::Enabled {
            budget_tokens: 32768,
        });
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        assert!(
            request.thinking.is_some(),
            "Thinking should be Some when enabled"
        );
        let thinking = request.thinking.unwrap();
        assert_eq!(thinking["type"], "enabled");
        assert_eq!(thinking["budget_tokens"], 32768);
    }

    #[test]
    fn test_build_api_request_thinking_enabled_serialization() {
        // Verify the full request serializes correctly with thinking
        let config = make_loop_config_with_thinking(ThinkingConfig::Enabled {
            budget_tokens: 16384,
        });
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        let json = serde_json::to_value(&request).unwrap();
        assert!(
            json.get("thinking").is_some(),
            "Serialized request should contain thinking field"
        );
        assert_eq!(json["thinking"]["type"], "enabled");
        assert_eq!(json["thinking"]["budget_tokens"], 16384);
    }

    #[test]
    fn test_build_api_request_thinking_disabled_serialization() {
        // Verify the full request serializes correctly without thinking
        let config = make_loop_config_with_thinking(ThinkingConfig::Disabled);
        let messages = make_test_messages();
        let request = build_api_request(&messages, &config);
        let json = serde_json::to_value(&request).unwrap();
        assert!(
            json.get("thinking").is_none(),
            "Serialized request should not contain thinking field when disabled"
        );
    }

    #[test]
    fn test_update_thinking_config() {
        let mut engine = QueryEngine::new(make_config());
        // Default is Disabled
        engine.update_thinking_config(ThinkingConfig::Enabled {
            budget_tokens: 8192,
        });
        // Verify by checking the config was updated (we can't directly access config,
        // but we can verify through the ThinkingConfig serialization)
        engine.update_thinking_config(ThinkingConfig::Disabled);
        engine.update_thinking_config(ThinkingConfig::Adaptive);
        // No panic means success
    }

    #[test]
    fn test_thinking_chunk_event_serialization() {
        let event = EngineEvent::ThinkingChunk {
            content: "Let me analyze this...".to_string(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "thinking_chunk");
        assert_eq!(json["content"], "Let me analyze this...");
    }

    #[test]
    fn test_thinking_chunk_event_roundtrip() {
        let event = EngineEvent::ThinkingChunk {
            content: "Step 1: Parse the input".to_string(),
        };
        let json_str = serde_json::to_string(&event).unwrap();
        let deserialized: EngineEvent = serde_json::from_str(&json_str).unwrap();
        match deserialized {
            EngineEvent::ThinkingChunk { content } => {
                assert_eq!(content, "Step 1: Parse the input");
            }
            _ => panic!("Expected ThinkingChunk"),
        }
    }
}

#[cfg(test)]
mod cleanup_pass0_tests {
    use super::*;
    use crate::models::message::{ApiAssistantMessage, ApiUserMessage, ContentBlock};

    fn user_with_results(ids: &[(&str, &str)]) -> Message {
        let blocks: Vec<Value> = ids
            .iter()
            .map(|(id, content)| {
                if *id == "text" {
                    serde_json::json!({"type": "text", "text": content})
                } else {
                    serde_json::json!({"type": "tool_result", "tool_use_id": id, "content": content})
                }
            })
            .collect();
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::Array(blocks),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    fn plain_user(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String(text.to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    fn assistant_with_tool_use(id: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::ToolUse {
                        id: id.to_string(),
                        name: "Bash".to_string(),
                        input: serde_json::json!({}),
                    }],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        }
    }

    fn make_engine_with(messages: Vec<Message>) -> QueryEngine {
        let config = crate::engine::query_engine::QueryEngineConfig {
            cwd: PathBuf::from("/tmp"),
            tool_registry: None,
            tools: vec![],
            excluded_tools: vec![],
            api_client: Arc::new(crate::api::unified::UnifiedClient::new_anthropic(
                crate::api::protocol::ApiClientConfig {
                    api_key: "test-key".to_string(),
                    base_url: None,
                    max_retries: None,
                    api_path: None,
                },
            )),
            model: "test-model".to_string(),
            thinking_config: ThinkingConfig::Disabled,
            max_turns: None,
            max_budget_usd: None,
            custom_system_prompt: None,
            append_system_prompt: None,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 1,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            max_tokens_budget: None,
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            services: EngineServices {
                // #1098: hermetic construction — never read the real
                // ~/.kervan/AGENTS.md from engine-construction tests.
                project_instructions_loader: Some(Arc::new(|_| None)),
                ..EngineServices::default()
            },
            api_timeout_secs: 300,
        };
        let mut engine = QueryEngine::new(config);
        engine.set_messages(messages);
        engine
    }

    fn block_summary(msg: &Message) -> Vec<String> {
        match &msg.content {
            MessageContent::User { message, .. } => match &message.content {
                Value::Array(arr) => arr
                    .iter()
                    .map(|b| {
                        b.get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?")
                            .to_string()
                    })
                    .collect(),
                Value::String(_) => vec!["string".to_string()],
                _ => vec![],
            },
            _ => vec![],
        }
    }

    #[test]
    fn orphan_result_only_user_message_is_removed() {
        // Assistant never issued tu_orphan — the whole result-only user
        // message must go (restore-slice shape).
        let mut engine = make_engine_with(vec![
            plain_user("question"),
            assistant_with_tool_use("tu_1"),
            user_with_results(&[("tu_1", "ok")]),
            user_with_results(&[("tu_orphan", "lost")]),
        ]);
        engine.cleanup_incomplete_tool_calls();
        assert_eq!(engine.get_messages().len(), 3);
    }

    #[test]
    fn mixed_user_message_keeps_valid_strips_orphan() {
        let mut engine = make_engine_with(vec![
            assistant_with_tool_use("tu_1"),
            user_with_results(&[("tu_1", "ok"), ("tu_orphan", "lost")]),
        ]);
        engine.cleanup_incomplete_tool_calls();
        assert_eq!(engine.get_messages().len(), 2);
        let summary = block_summary(&engine.get_messages()[1]);
        assert_eq!(summary, vec!["tool_result"]);
    }

    #[test]
    fn mixed_message_with_text_keeps_the_text_block() {
        let assistant_text = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::Text {
                        text: "let me check".to_string(),
                    }],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        };
        let mut engine = make_engine_with(vec![
            assistant_text,
            user_with_results(&[("text", "answer"), ("tu_orphan", "lost")]),
        ]);
        engine.cleanup_incomplete_tool_calls();
        assert_eq!(engine.get_messages().len(), 2);
        let summary = block_summary(&engine.get_messages()[1]);
        assert_eq!(summary, vec!["text"]);
    }

    #[test]
    fn valid_pairs_and_stub_injection_still_work() {
        // The assistant issued tu_1 and tu_2 but only tu_1's result arrived:
        // Pass 0 must strip nothing (tu_1 is valid, tu_2 has no RESULT to be
        // orphaned) and Pass 1 must inject the error stub for tu_2.
        let both = assistant_with_tool_use("tu_1");
        let both = {
            let mut m = both;
            if let MessageContent::Assistant { message, .. } = &mut m.content {
                message.content.push(ContentBlock::ToolUse {
                    id: "tu_2".to_string(),
                    name: "Read".to_string(),
                    input: serde_json::json!({}),
                });
            }
            m
        };
        let mut engine = make_engine_with(vec![both, user_with_results(&[("tu_1", "ok")])]);
        engine.cleanup_incomplete_tool_calls();
        match &engine.get_messages()[1].content {
            MessageContent::User { message, .. } => match &message.content {
                Value::Array(arr) => {
                    assert_eq!(arr.len(), 2, "Pass 1 must inject the stub for tu_2");
                    assert_eq!(arr[1]["tool_use_id"], "tu_2");
                    assert_eq!(arr[1]["is_error"], true);
                }
                _ => panic!("expected array"),
            },
            _ => panic!("expected user message"),
        }
    }

    #[tokio::test]
    async fn pre_query_tail_trim_keeps_last_100_and_reports_changed() {
        let msgs: Vec<Message> = (0..150).map(|i| plain_user(&format!("m{i}"))).collect();
        let mut engine = make_engine_with(msgs);
        assert!(
            engine
                .execute_pre_query_compact(CompactPlan::TailTrim, 0)
                .await
        );
        assert_eq!(engine.get_messages().len(), EMERGENCY_TAIL_KEEP);
    }

    #[tokio::test]
    async fn pre_query_tail_trim_on_short_history_is_noop() {
        let msgs: Vec<Message> = (0..50).map(|i| plain_user(&format!("m{i}"))).collect();
        let mut engine = make_engine_with(msgs);
        assert!(
            !engine
                .execute_pre_query_compact(CompactPlan::TailTrim, 0)
                .await
        );
        assert_eq!(engine.get_messages().len(), 50);
    }

    #[tokio::test]
    async fn pre_query_session_memory_noop_does_not_fall_through_to_tail_trim() {
        // Empty session memory is unavailable: the SessionMemory arm must
        // report not-compacted and leave history untouched — no tail-trim
        // fallthrough (#964 semantics).
        let dir = tempfile::TempDir::new().expect("tempdir");
        let sm = Arc::new(SessionMemory::load_in(dir.path(), "test-session"));
        let msgs: Vec<Message> = (0..600).map(|i| plain_user(&format!("m{i}"))).collect();
        let mut engine = make_engine_with(msgs);
        engine.config.session_memory = Some(sm);
        assert!(
            !engine
                .execute_pre_query_compact(CompactPlan::SessionMemory, 0)
                .await
        );
        assert_eq!(engine.get_messages().len(), 600);
    }
}
