//! Memory decay algorithm implementation.
//!
//! This module implements the automatic memory importance decay mechanism.
//! Memories that are frequently accessed remain relevant, while unused memories
//! gradually fade and eventually get archived.

use serde::{Deserialize, Serialize};

use crate::engine::memory::MemoryEntry;

/// Default decay rate per day (0.99 = 1% decay per day).
const DEFAULT_DECAY_RATE: f64 = 0.99;

/// Default boost when memory is recalled (0.1).
const DEFAULT_RECALL_BOOST: f64 = 0.1;

/// Default boost when user confirms memory relevance (0.2).
const DEFAULT_CONFIRM_BOOST: f64 = 0.2;

/// Default penalty when user rejects memory relevance (0.3).
const DEFAULT_REJECT_PENALTY: f64 = 0.3;

/// Default threshold below which memories are archived (0.1).
const DEFAULT_ARCHIVE_THRESHOLD: f64 = 0.1;

/// Default maximum number of memory entries before cleanup is triggered.
const DEFAULT_MAX_ENTRIES: usize = 1000;

/// Default cleanup interval in hours (24 = daily).
const DEFAULT_CLEANUP_INTERVAL_HOURS: u64 = 24;

/// Default character budget for the memory prompt fragment (6000 ≈ 1500 tokens).
const DEFAULT_PROMPT_CHAR_BUDGET: usize = 6000;

/// Default importance assigned to decisions extracted from deliverables (0.85).
const DEFAULT_DECISION_MIN_IMPORTANCE: f64 = 0.85;

fn default_cleanup_interval_hours() -> u64 {
    DEFAULT_CLEANUP_INTERVAL_HOURS
}

fn default_prompt_char_budget() -> usize {
    DEFAULT_PROMPT_CHAR_BUDGET
}

fn default_decision_min_importance() -> f64 {
    DEFAULT_DECISION_MIN_IMPORTANCE
}

fn default_decision_extraction_enabled() -> bool {
    true
}

/// Configuration for memory decay behavior.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DecayConfig {
    /// Decay rate per day (e.g., 0.99 means 1% decay per day).
    /// Higher values = slower decay.
    #[serde(default = "default_decay_rate")]
    pub decay_rate: f64,

    /// Importance boost when memory is recalled.
    #[serde(default = "default_recall_boost")]
    pub recall_boost: f64,

    /// Importance boost when user confirms memory relevance.
    #[serde(default = "default_confirm_boost")]
    pub confirm_boost: f64,

    /// Importance penalty when user rejects memory relevance.
    #[serde(default = "default_reject_penalty")]
    pub reject_penalty: f64,

    /// Importance threshold below which memories are archived.
    #[serde(default = "default_archive_threshold")]
    pub archive_threshold: f64,

    /// Maximum number of memory entries before cleanup.
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,

    /// Interval in hours between cleanup runs.
    /// Default: 24 (daily).
    #[serde(default = "default_cleanup_interval_hours")]
    pub cleanup_interval_hours: u64,

    /// Character budget for the long-term memory prompt fragment.
    /// The fragment keeps the highest-scoring entries within this budget;
    /// the rest stay reachable through the MemorySearch tool.
    /// Default: 6000 (~1500 tokens).
    #[serde(default = "default_prompt_char_budget")]
    pub prompt_char_budget: usize,

    /// Automatic architectural-decision extraction tuning.
    /// Default: enabled, decisions persisted with importance 0.85.
    #[serde(default)]
    pub decision_extraction: DecisionExtractionConfig,
}

fn default_decay_rate() -> f64 {
    DEFAULT_DECAY_RATE
}

fn default_recall_boost() -> f64 {
    DEFAULT_RECALL_BOOST
}

fn default_confirm_boost() -> f64 {
    DEFAULT_CONFIRM_BOOST
}

fn default_reject_penalty() -> f64 {
    DEFAULT_REJECT_PENALTY
}

fn default_archive_threshold() -> f64 {
    DEFAULT_ARCHIVE_THRESHOLD
}

fn default_max_entries() -> usize {
    DEFAULT_MAX_ENTRIES
}

impl Default for DecayConfig {
    fn default() -> Self {
        Self {
            decay_rate: DEFAULT_DECAY_RATE,
            recall_boost: DEFAULT_RECALL_BOOST,
            confirm_boost: DEFAULT_CONFIRM_BOOST,
            reject_penalty: DEFAULT_REJECT_PENALTY,
            archive_threshold: DEFAULT_ARCHIVE_THRESHOLD,
            max_entries: DEFAULT_MAX_ENTRIES,
            cleanup_interval_hours: DEFAULT_CLEANUP_INTERVAL_HOURS,
            prompt_char_budget: DEFAULT_PROMPT_CHAR_BUDGET,
            decision_extraction: DecisionExtractionConfig::default(),
        }
    }
}

/// Configuration for automatic architectural-decision extraction from
/// team deliverables (see [`crate::engine::memory::extractor`]).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DecisionExtractionConfig {
    /// Whether deliverables are scanned and their decisions persisted.
    /// Default: true (extraction active).
    #[serde(default = "default_decision_extraction_enabled")]
    pub enabled: bool,

    /// Importance assigned to decisions persisted from deliverables.
    /// Values outside 0.0–1.0 are clamped at the extraction site.
    /// Default: 0.85.
    #[serde(default = "default_decision_min_importance")]
    pub min_importance: f64,
}

impl Default for DecisionExtractionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_importance: DEFAULT_DECISION_MIN_IMPORTANCE,
        }
    }
}

impl DecayConfig {
    /// Create a new DecayConfig with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load decay config from the main config file's "memory" section.
    /// Returns default config if not found or on error.
    #[deprecated(
        note = "Pass DecayConfig from KervanConfig or MemoryStore::decay_config() instead of reading disk"
    )]
    pub fn load() -> Self {
        let config_path = crate::config::config_path();
        match std::fs::read_to_string(&config_path) {
            Ok(content) => {
                // Try to parse the memory section from the config
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(memory) = json.get("memory") {
                        if let Ok(config) = serde_json::from_value(memory.clone()) {
                            return config;
                        }
                    }
                }
                Self::default()
            }
            Err(_) => Self::default(),
        }
    }
}

/// Calculate the decayed importance score after a given number of days.
///
/// The decay formula is: `score = importance * decay_rate^days`
///
/// # Arguments
/// * `memory` - The memory entry to calculate decay for
/// * `days` - Number of days since the memory was last updated/recalled
/// * `config` - Decay configuration parameters
///
/// # Returns
/// The decayed importance score (0.0 to 1.0)
///
/// # Example
/// ```ignore
/// let memory = MemoryEntry { importance: 1.0, ... };
/// let config = DecayConfig::default();
/// let decayed = decay_score(&memory, 10.0, &config);
/// // After 10 days: 1.0 * 0.99^10 ≈ 0.904
/// ```
pub fn decay_score(memory: &MemoryEntry, days: f64, config: &DecayConfig) -> f64 {
    let decayed = memory.importance * config.decay_rate.powf(days);
    // Clamp to valid range [0.0, 1.0]
    decayed.clamp(0.0, 1.0)
}

/// Days since the entry's recency anchor: the last recall if there was one,
/// else creation. The one rule both maintenance decay and prompt-fragment
/// ranking must agree on — unparseable or future timestamps count as 0 days.
pub fn days_since_anchor(memory: &MemoryEntry) -> f64 {
    let anchor = memory
        .last_recalled_at
        .as_deref()
        .unwrap_or(&memory.created_at);
    chrono::DateTime::parse_from_rfc3339(anchor)
        .map(|dt| (chrono::Utc::now() - dt.with_timezone(&chrono::Utc)).num_days() as f64)
        .unwrap_or(0.0)
        .max(0.0)
}

/// Boost importance when memory is recalled.
///
/// Increases the memory's importance by `recall_boost`, increments the recall count,
/// and updates the last_recalled_at timestamp.
///
/// # Arguments
/// * `memory` - The memory entry to boost (modified in place)
/// * `config` - Decay configuration parameters
///
/// # Example
/// ```ignore
/// let mut memory = MemoryEntry { importance: 0.5, recall_count: 0, ... };
/// let config = DecayConfig::default();
/// boost_on_recall(&mut memory, &config);
/// // importance is now min(0.5 + 0.1, 1.0) = 0.6
/// // recall_count is now 1
/// ```
pub fn boost_on_recall(memory: &mut MemoryEntry, config: &DecayConfig) {
    memory.importance = (memory.importance + config.recall_boost).min(1.0);
    memory.recall_count += 1;
    memory.last_recalled_at = Some(now_iso8601());
}

/// Boost importance when user confirms memory relevance.
///
/// Called when a user explicitly confirms that a memory is relevant/accurate.
/// Provides a larger boost than recall.
///
/// # Arguments
/// * `memory` - The memory entry to boost (modified in place)
/// * `config` - Decay configuration parameters
///
/// # Example
/// ```ignore
/// let mut memory = MemoryEntry { importance: 0.5, ... };
/// let config = DecayConfig::default();
/// boost_on_confirm(&mut memory, &config);
/// // importance is now min(0.5 + 0.2, 1.0) = 0.7
/// ```
pub fn boost_on_confirm(memory: &mut MemoryEntry, config: &DecayConfig) {
    memory.importance = (memory.importance + config.confirm_boost).min(1.0);
    // Also update recall info
    memory.recall_count += 1;
    memory.last_recalled_at = Some(now_iso8601());
}

/// Reduce importance when user rejects memory relevance.
///
/// Called when a user indicates that a memory is no longer relevant or accurate.
/// Reduces the importance, potentially leading to archival.
///
/// # Arguments
/// * `memory` - The memory entry to penalize (modified in place)
/// * `config` - Decay configuration parameters
///
/// # Example
/// ```ignore
/// let mut memory = MemoryEntry { importance: 0.5, ... };
/// let config = DecayConfig::default();
/// penalize_on_reject(&mut memory, &config);
/// // importance is now max(0.5 - 0.3, 0.0) = 0.2
/// ```
pub fn penalize_on_reject(memory: &mut MemoryEntry, config: &DecayConfig) {
    memory.importance = (memory.importance - config.reject_penalty).max(0.0);
}

/// Check if a memory should be archived based on its importance.
///
/// # Arguments
/// * `memory` - The memory entry to check
/// * `config` - Decay configuration parameters
///
/// # Returns
/// `true` if the memory's importance is below the archive threshold
pub fn should_archive(memory: &MemoryEntry, config: &DecayConfig) -> bool {
    memory.importance < config.archive_threshold
}

/// Apply decay to all memories and return those that should be archived.
///
/// This is the main entry point for the periodic cleanup task.
/// For each memory:
/// 1. Calculate days since last recall (or creation if never recalled)
/// 2. Apply decay formula
/// 3. Check if it should be archived
///
/// # Arguments
/// * `memories` - List of memory entries to process (modified in place)
/// * `config` - Decay configuration parameters
///
/// # Returns
/// A vector of memory IDs that should be archived
pub fn apply_decay(memories: &mut [MemoryEntry], config: &DecayConfig) -> Vec<String> {
    let mut to_archive = Vec::new();

    for memory in memories.iter_mut() {
        // Skip already archived memories
        if memory.archived {
            continue;
        }

        let days = days_since_anchor(memory);

        // Write the decayed score AND advance its recency anchor in the same
        // step. Without the anchor advance the next maintenance pass would
        // exponentiate from the original age again, compounding decay and
        // archiving entries prematurely (#1189). Prompt ranking uses the same
        // anchor, so it sees the freshly decayed score (days = 0) afterwards.
        memory.importance = decay_score(memory, days, config);
        memory.last_recalled_at = Some(now_iso8601());

        // Check if should be archived
        if should_archive(memory, config) {
            memory.archived = true;
            to_archive.push(memory.id.clone());
        }
    }

    to_archive
}

/// Get current time as ISO8601 string.
fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339()
}

#[cfg(test)]
#[path = "decay_tests.rs"]
mod tests;
