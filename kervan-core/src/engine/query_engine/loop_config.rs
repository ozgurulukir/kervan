//! Per-query loop config assembly (#962): `QueryLoopConfig::from_engine`
//! owns the hand-copy that used to live inline in
//! `submit_message_with_attachments` — excluded-tools snapshot, live
//! memory/evolution prompt fragments, and service unpacking — so adding
//! an engine knob touches the two config structs plus this one seam.
//!
//! Split out of `query_engine.rs` (the `turn_sync` precedent) so the
//! file-length ratchet stays honest.

use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::failover::recent_messages_snapshot;
use crate::engine::kit::HeadlessEngineKit;
use crate::engine::query_engine::{QueryEngine, QueryLoopConfig};
use crate::engine::token_counter::BudgetStatus;

/// Project-instructions loader seam type (#1098): given a workspace cwd,
/// return the combined instruction block, if any.
pub type ProjectInstructionsLoader = Arc<dyn Fn(&std::path::Path) -> Option<String> + Send + Sync>;

/// Daemon-injected services grouped into one value (#962), so headless
/// constructors pass a single bundle instead of nine `Option` fields on
/// `QueryEngineConfig`. `Default` is the all-`None` bundle.
#[derive(Clone, Default)]
pub struct EngineServices {
    /// Local telemetry recorder; `None` disables recording.
    pub telemetry: Option<Arc<crate::engine::telemetry::collector::TelemetryCollector>>,
    /// Evolution engine for trajectory recording; `None` disables it.
    pub evolution: Option<Arc<crate::engine::evolution::EvolutionEngine>>,
    /// Shared tool-health tracker; `None` = fresh per-query tracker.
    pub tool_health: Option<Arc<crate::engine::tool_health::ToolHealthTracker>>,
    /// Shared file cache for reducing redundant file reads.
    pub file_cache: Option<Arc<tokio::sync::Mutex<crate::engine::file_cache::FileCache>>>,
    /// Tool result store for persisting large outputs to disk.
    pub tool_result_store: Option<Arc<crate::engine::tool_result_store::ToolResultStore>>,
    /// Long-term memory store; `None` = no memory injection.
    pub memory_store: Option<Arc<crate::engine::memory::MemoryStore>>,
    /// Memory registry for the merged global+project prompt fragment
    /// (#1367). When set, prompt assembly resolves global + the store
    /// for this engine's cwd through it (a distinct `memory_store`
    /// spawn override wins as the project source); when `None`, the
    /// single `memory_store` above is the only prompt source.
    pub memory_stores: Option<Arc<crate::engine::memory::MemoryStoreRegistry>>,
    /// Permission bridge for this engine. Only the daemon's interactive
    /// session carries an interactive bridge (uncovered asks prompt a
    /// human); headless bridges (teams.tool_permissions inherit/bypass)
    /// resolve the operator's rules and fail an uncovered ask closed
    /// immediately — never a prompt. `None` consults no rules at all
    /// (library/test engines, read_only default kits).
    pub permission: Option<crate::permissions::PermissionBridge>,
    /// Optional custom sessions directory (defaults to ~/.kervan/sessions).
    pub sessions_dir: Option<PathBuf>,
    /// Project-instructions loader seam (#1098): `QueryEngine::new`,
    /// `refresh_context_cache`, and the per-turn stat refresh (#1143) call
    /// this instead of `load_project_instructions` when set. Production
    /// leaves it `None` (the real loader: state-root global layer first,
    /// then the project trio); tests inject a loader that never touches
    /// the real `~/.kervan/AGENTS.md`, so engine construction stays hermetic.
    pub project_instructions_loader: Option<ProjectInstructionsLoader>,
    /// Execution locality propagated into `QueryLoopConfig` -> `ToolContext`
    /// so nested tool calls preserve remote provenance.
    pub locality: crate::tools::trait_def::ExecutionLocality,
    /// Originating caller node URN when dispatched across the mesh.
    pub caller_node_urn: Option<String>,
}

impl EngineServices {
    /// Bundle the shared daemon services out of a headless kit. The kit's
    /// headless permission bridge (present with `teams.tool_permissions`
    /// inherit/bypass) flows through: an Ask it cannot resolve still fails
    /// closed immediately, never an interactive prompt. Callers that must
    /// run fully permission-less override `permission` with `None` via
    /// struct-update syntax.
    pub fn from_kit(kit: &HeadlessEngineKit) -> Self {
        Self {
            telemetry: kit.telemetry.clone(),
            evolution: kit.evolution.clone(),
            tool_health: Some(Arc::clone(&kit.tool_health)),
            file_cache: kit.file_cache.clone(),
            tool_result_store: kit.tool_result_store.clone(),
            memory_store: kit.memory_store.clone(),
            memory_stores: kit.memory_stores.clone(),
            permission: kit.permission.clone(),
            sessions_dir: kit.sessions_dir.clone(),
            project_instructions_loader: None,
            locality: crate::tools::trait_def::ExecutionLocality::Local,
            caller_node_urn: None,
        }
    }

    /// Load project instructions through the injected seam when present,
    /// else the production loader (#1098).
    pub fn load_project_instructions(&self, cwd: &std::path::Path) -> Option<String> {
        match &self.project_instructions_loader {
            Some(loader) => loader(cwd),
            None => crate::engine::api_builder::load_project_instructions(cwd),
        }
    }
}

/// Cheap stat fingerprint of the instruction candidates (#1143): one
/// `(len, mtime)` per candidate path, `None` when the file is absent or
/// unstatable. Compared per turn so an unchanged tree never re-reads the
/// files. Known blind spot, accepted for a stat-only check: a rewrite that
/// preserves both size and mtime is invisible until the next real change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionSignature(pub Vec<(PathBuf, Option<(u64, std::time::SystemTime)>)>);

/// Stat the current candidates — the same list the loader reads, resolved
/// through the state-root seam (never an inline home join, #669).
fn current_instruction_signature(cwd: &std::path::Path) -> InstructionSignature {
    let user_agents_md = crate::brand::home_opt().map(|root| root.join("AGENTS.md"));
    InstructionSignature(
        crate::engine::api_builder::instruction_candidate_paths(cwd, user_agents_md.as_deref())
            .into_iter()
            .map(|(_, path)| {
                let stamp = std::fs::metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok().map(|t| (m.len(), t)));
                (path, stamp)
            })
            .collect(),
    )
}

/// The engine's project-instructions cache cell (#1143): loaded text plus
/// the stat signature it was loaded under. Behind `Arc<Mutex<..>>` so the
/// per-turn refresh runs from `from_engine`'s shared `&QueryEngine`
/// reference; the lock is held only for the stat + conditional reload,
/// never across an await.
pub struct CachedInstructions {
    text: Option<String>,
    signature: InstructionSignature,
}

impl CachedInstructions {
    /// Load through the services seam and fingerprint the candidates.
    pub fn load(services: &EngineServices, cwd: &std::path::Path) -> Self {
        Self {
            text: services.load_project_instructions(cwd),
            signature: current_instruction_signature(cwd),
        }
    }

    /// Reload only when a candidate's `(len, mtime)` changed since the
    /// last load; stat errors read as "unchanged" (a failed stat must
    /// never fail the turn). Scope decision (#1143): instructions ONLY —
    /// rules and git keep their construction-time/`refresh_context_cache`
    /// semantics, so the per-turn path never silently widens.
    pub fn refresh_if_changed(&mut self, services: &EngineServices, cwd: &std::path::Path) {
        let fresh = current_instruction_signature(cwd);
        if fresh != self.signature {
            self.text = services.load_project_instructions(cwd);
            self.signature = fresh;
        }
    }

    /// Unconditional reload (the manual `refresh_context_cache` path).
    pub fn reload(&mut self, services: &EngineServices, cwd: &std::path::Path) {
        *self = Self::load(services, cwd);
    }

    /// The cached instruction block, if any.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// Append the live long-term-memory prompt blocks to `prompt` (#1363,
/// #1367). With a registry, the merged global+project fragment is
/// resolved for the engine cwd — a distinct `memory_store` (interactive
/// session store or spawn-time override) wins as the project source,
/// preserving within-run freshness for stores the caller already
/// writes through; the registry default is the global source. Without
/// one, the single `memory_store` is the only source, byte-identical
/// to before. Prefetch scores against the latest genuine user message;
/// team sub-agents built from the kit reach this same seam via
/// `EngineServices::from_kit`.
async fn append_memory_prompt(
    prompt: Option<String>,
    services: &EngineServices,
    cwd: &std::path::Path,
    messages: &[crate::models::message::Message],
) -> Option<String> {
    fn append(prompt: Option<String>, text: String) -> Option<String> {
        match prompt {
            Some(base) => Some(format!("{base}\n\n{text}")),
            None => Some(text),
        }
    }
    if let Some(registry) = &services.memory_stores {
        let global = registry.default_store();
        let project = match &services.memory_store {
            Some(store) if !Arc::ptr_eq(store, &global) => {
                // An override wins only when it actually backs this
                // cwd’s project file (interactive session store or a
                // spawn-time `load_for_project(cwd)`); a store bound to
                // some other project must never leak into this prompt.
                let resolved = registry.store_for(cwd);
                if store.file_path().await == resolved.file_path().await {
                    Arc::clone(store)
                } else {
                    resolved
                }
            }
            _ => registry.store_for(cwd),
        };
        let query = if global.decay_config().relevant_prefetch {
            crate::engine::memory::latest_user_query(messages)
        } else {
            None
        };
        if let Some(merged) =
            crate::engine::memory::build_merged_prompt_memory(&global, &project, query.as_deref())
                .await
        {
            let prompt = match merged.append_text {
                Some(text) => append(prompt, text),
                None => prompt,
            };
            // Reinforce prompt-shown entries (#1363), enabled by default
            // (`prompt_recall_boost: false` opts out), each on the store
            // that holds it: `record_recall`'s debounce coalesces a burst
            // of turns into one trailing rewrite; degraded stores drop it.
            let global_cfg = global.decay_config();
            if global_cfg.prompt_recall_boost {
                if !merged.global_shown_ids.is_empty() {
                    global
                        .record_recall(&merged.global_shown_ids, &global_cfg)
                        .await;
                }
                if !merged.project_shown_ids.is_empty() {
                    // Same operator config as the global boost: a
                    // spawn-override store carries the default config,
                    // and boosting with it would diverge from the parent.
                    project
                        .record_recall(&merged.project_shown_ids, &global_cfg)
                        .await;
                }
            }
            return prompt;
        }
        return prompt;
    }
    if let Some(store) = &services.memory_store {
        let query = if store.decay_config().relevant_prefetch {
            crate::engine::memory::latest_user_query(messages)
        } else {
            None
        };
        if let Some(memory) = store.build_prompt_memory(query.as_deref()).await {
            let prompt = match memory.append_text() {
                Some(text) => append(prompt, text),
                None => prompt,
            };
            let decay_cfg = store.decay_config();
            if decay_cfg.prompt_recall_boost && !memory.shown_ids.is_empty() {
                store.record_recall(&memory.shown_ids, &decay_cfg).await;
            }
            return prompt;
        }
    }
    prompt
}

/// Per-query inputs to `QueryLoopConfig::from_engine` that are not
/// derivable from the engine at submit time (#962).
pub struct PerQueryParams {
    /// Pre-computed budget status, already nulled by the caller when
    /// pre-query compaction invalidated the estimate (#439).
    pub initial_budget: Option<(BudgetStatus, u64)>,
}

impl QueryLoopConfig {
    /// Assemble the spawned loop's config from the live engine (#962):
    /// excluded-tools snapshot, live memory/evolution prompt fragments
    /// (evolution nudges are consumed here, interactively only), and
    /// service unpacking. Fresh per query: the expanded-tools set, the
    /// adaptive compact tracker, and the tool-health tracker when the
    /// engine has none configured.
    pub async fn from_engine(engine: &QueryEngine, per_query: PerQueryParams) -> Self {
        let config = &engine.config;
        // Per-turn change-detected instructions reload (#1143): stat the
        // four candidates and re-read only on a size/mtime change, so a
        // mid-session AGENTS.md edit lands next turn instead of never.
        // Instructions only — rules/git keep their existing semantics.
        let project_instructions = {
            let mut cached = engine
                .cached_project_instructions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cached.refresh_if_changed(&config.services, &config.cwd);
            cached.text().map(str::to_string)
        };
        Self {
            api_client: Arc::clone(&config.api_client),
            tools: match &config.tool_registry {
                Some(registry) => {
                    if config.excluded_tools.is_empty() {
                        registry.snapshot()
                    } else {
                        let excluded_refs: Vec<&str> =
                            config.excluded_tools.iter().map(|s| s.as_str()).collect();
                        registry.snapshot_without(&excluded_refs)
                    }
                }
                None => {
                    if config.excluded_tools.is_empty() {
                        config.tools.clone()
                    } else {
                        config
                            .tools
                            .iter()
                            .filter(|t| !config.excluded_tools.contains(&t.name().to_string()))
                            .cloned()
                            .collect()
                    }
                }
            },
            expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            model: config.model.clone(),
            max_turns: config.max_turns,
            cwd: config.cwd.clone(),
            custom_system_prompt: config.custom_system_prompt.clone(),
            // Live fragments join the cached prefix once per query: fresh
            // long-term memories (MemoryTool writes mid-session) and
            // pending evolution nudges (session review / self-eval /
            // skill candidates — the nudges are consumed here, which is
            // the true "next session" boundary in a long-lived daemon).
            // Both change rarely, so the prompt cache stays stable
            // between changes.
            append_system_prompt: {
                let mut prompt = config.append_system_prompt.clone();
                prompt =
                    append_memory_prompt(prompt, &config.services, &config.cwd, &engine.messages)
                        .await;
                if let Some(evolution) = &config.services.evolution {
                    // Nudges are consumed interactively only: headless
                    // engines must never steal the user's pending review.
                    // A headless bridge (teams.tool_permissions inherit /
                    // bypass) resolves tool rules but is not a human, so
                    // interactivity — not bridge presence — is the gate. The
                    // atomic rename inside the fragment guards concurrent
                    // engines.
                    if config
                        .services
                        .permission
                        .as_ref()
                        .is_some_and(|p| p.interactive)
                    {
                        if let Some(frag) = evolution.build_prompt_fragment(&config.cwd).await {
                            prompt = match prompt {
                                Some(base) => Some(format!("{base}\n\n{frag}")),
                                None => Some(frag),
                            };
                        }
                    }
                }
                prompt
            },
            project_instructions,
            git_info: engine.cached_git_info.clone(),
            thinking_config: config.thinking_config.clone(),
            abort_rx: engine.abort_rx.clone(),
            session_id: config.session_id.clone(),
            fallback_models: config.fallback_models.clone(),
            max_retries_per_model: config.max_retries_per_model,
            token_counter: Arc::clone(&engine.token_counter),
            parent_turn_id: config.parent_turn_id,
            agent_label: config.agent_label.clone(),
            team_id: config.team_id.clone(),
            task_id: config.task_id.clone(),
            session_memory: config.session_memory.as_ref().map(Arc::clone),
            compact_fail_count: engine.compact_fail_count,
            recent_messages_for_rules: recent_messages_snapshot(&engine.messages),
            file_cache: config.services.file_cache.as_ref().map(Arc::clone),
            tool_result_store: config.services.tool_result_store.as_ref().map(Arc::clone),
            // A pre-query compaction invalidated the estimate taken before
            // it; the caller nulled `initial_budget` in that case (#439).
            initial_budget: per_query.initial_budget,
            cached_rules_raw: engine.cached_rules_raw.clone(),
            adaptive_compact: super::AdaptiveCompactTracker::new(),
            tool_health: config
                .services
                .tool_health
                .clone()
                .unwrap_or_else(|| Arc::new(crate::engine::tool_health::ToolHealthTracker::new())),
            permission: config.services.permission.clone(),
            context_window: config.context_window,
            auto_compact_threshold_ratio: config.auto_compact_threshold_ratio,
            max_budget_usd: config.max_budget_usd,
            max_tokens_budget: config.max_tokens_budget,
            max_tokens: config.max_tokens,
            micro_compact: config.micro_compact,
            telemetry: config.services.telemetry.clone(),
            evolution: config.services.evolution.clone(),
            sessions_dir: config.services.sessions_dir.clone(),
            api_timeout_secs: config.api_timeout_secs,
            locality: config.services.locality.clone(),
            caller_node_urn: config.services.caller_node_urn.clone(),
        }
    }
}

#[cfg(test)]
#[path = "loop_config_tests.rs"]
mod tests;
