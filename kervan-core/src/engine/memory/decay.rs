//! Memory decay algorithm implementation.
//!
//! This module implements the automatic memory importance decay mechanism.
//! Memories that are frequently accessed remain relevant, while unused memories
//! gradually fade and eventually get archived.

use serde::{Deserialize, Serialize};

use super::write::MemoryWritePolicy;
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

/// Default deterministic consolidation interval in hours (24 = daily).
const DEFAULT_CONSOLIDATION_INTERVAL_HOURS: u64 = 24;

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

fn default_enabled() -> bool {
    true
}

fn default_consolidation_interval_hours() -> u64 {
    DEFAULT_CONSOLIDATION_INTERVAL_HOURS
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

    /// Whether bi-temporal validity filtering hides superseded entries
    /// from memory read paths (prompt fragment, search, listing).
    /// Default: true — set false to persist validity fields without
    /// enforcing them, so reads show every unarchived row.
    #[serde(default = "default_enabled")]
    pub temporal_enabled: bool,

    /// Whether model/operator topic writes supersede the previous
    /// active entry for their topic (`assist`, default) or merely append
    /// alongside it (`manual`). Structured sources
    /// (deliverable decisions, incidents) always use topic semantics.
    /// Supersede closing additionally requires `temporal_enabled`.
    #[serde(default)]
    pub write_policy: MemoryWritePolicy,

    /// Whether entries shown in the system prompt (main fragment and
    /// relevant-prefetch block) are reinforced via `record_recall`
    /// after the prompt is built (#1363). Default: true — set false
    /// so building a prompt writes nothing. `MemorySearch` never boosts (#1194).
    #[serde(default = "default_enabled")]
    pub prompt_recall_boost: bool,

    /// Whether query-relevant entries below the fragment cutoff are
    /// prefetched into a `## Relevant memory` block before the main
    /// fragment (#1363). Default: true — set false to omit the block.
    #[serde(default = "default_enabled")]
    pub relevant_prefetch: bool,

    /// Whether the single highest-scored shown entry is repeated once
    /// at the very end of the main fragment (#1363). Default: true —
    /// set false to omit the repeat.
    #[serde(default = "default_enabled")]
    pub endpoint_repeat: bool,

    /// Whether terminal evolution trajectories are distilled into
    /// `Experience` memory entries by a background, single-flight model
    /// call (#1364). Default: true — set false for zero model calls and
    /// zero writes from distillation.
    #[serde(default = "default_enabled")]
    pub experience_distillation: bool,

    /// Hours between deterministic consolidation passes inside the periodic
    /// memory maintenance loop (#1365). Default: 24 (mirrors
    /// `cleanup_interval_hours`); `0` disables both consolidation stages
    /// (deterministic pass and idle-time proposals). When enabled, the pass
    /// compacts duplicate/multi-active topic versions, repairs dangling
    /// supersede links, and reports near-duplicate clusters without merging them.
    #[serde(default = "default_consolidation_interval_hours")]
    pub consolidation_interval_hours: u64,

    /// Whether stage 2 (idle-time model proposals, #1369) runs on the
    /// consolidation cadence. Default: true — set false to keep the
    /// deterministic housekeeping pass while skipping proposal generation.
    /// Requires `consolidation_interval_hours > 0`.
    #[serde(default = "default_enabled")]
    pub proposals: bool,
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
            temporal_enabled: true,
            write_policy: MemoryWritePolicy::default(),
            prompt_recall_boost: true,
            relevant_prefetch: true,
            endpoint_repeat: true,
            experience_distillation: true,
            consolidation_interval_hours: DEFAULT_CONSOLIDATION_INTERVAL_HOURS,
            proposals: true,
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

/// Fractional days since the entry's recency anchor: the last recall if
/// there was one, else creation. The one rule both maintenance decay and
/// prompt-fragment ranking must agree on — unparseable or future timestamps
/// count as 0 days. Fractional (not whole-day) elapsed time so a sub-daily
/// maintenance interval (`cleanup_interval_hours` < 24) decays continuously
/// instead of skipping every pass within 24h of the previous one (#1246).
/// Maintenance decay advances this anchor after applying the score so the
/// stored value is not decayed twice (#1189).
pub fn days_since_anchor(memory: &MemoryEntry) -> f64 {
    let anchor = memory
        .last_recalled_at
        .as_deref()
        .unwrap_or(&memory.created_at);
    chrono::DateTime::parse_from_rfc3339(anchor)
        .map(|dt| {
            (chrono::Utc::now() - dt.with_timezone(&chrono::Utc)).num_seconds() as f64 / 86400.0
        })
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

        // Apply decay, then advance the SAME anchor prompt ranking reads:
        // `importance` already includes these `days`, so an immediate second
        // maintenance pass (or `decayed_score`) must not compound it. Entries
        // with no prior recall get an anchor too (#1189).
        if days > 0.0 {
            memory.importance = decay_score(memory, days, config);
            memory.last_recalled_at = Some(now_iso8601());
        }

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
mod tests {
    use super::*;
    use crate::engine::memory::store::MemoryCategory;

    fn create_test_memory(importance: f64) -> MemoryEntry {
        let mut e = MemoryEntry::new(
            "test content".to_string(),
            MemoryCategory::Fact,
            "test".to_string(),
            importance,
        );
        e.id = "test-id".to_string();
        e
    }

    #[test]
    fn test_default_config_values() {
        let config = DecayConfig::default();
        assert!((config.decay_rate - 0.99).abs() < f64::EPSILON);
        assert!((config.recall_boost - 0.1).abs() < f64::EPSILON);
        assert!((config.confirm_boost - 0.2).abs() < f64::EPSILON);
        assert!((config.reject_penalty - 0.3).abs() < f64::EPSILON);
        assert!((config.archive_threshold - 0.1).abs() < f64::EPSILON);
        assert_eq!(config.max_entries, 1000);
        assert_eq!(config.cleanup_interval_hours, 24);
        assert_eq!(config.prompt_char_budget, 6000);
        assert!(config.decision_extraction.enabled);
        assert!(config.temporal_enabled);
        assert_eq!(config.write_policy, MemoryWritePolicy::Assist);
        assert!(config.prompt_recall_boost);
        assert!(config.relevant_prefetch);
        assert!(config.endpoint_repeat);
        assert!(config.experience_distillation);
        assert_eq!(config.consolidation_interval_hours, 24);
        assert!(config.proposals);
    }

    #[test]
    fn test_serde_absent_keys_use_new_defaults() {
        let from_empty: DecayConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, DecayConfig::default());

        let from_partial: DecayConfig = serde_json::from_str(r#"{"decay_rate": 0.95}"#).unwrap();
        assert!((from_partial.decay_rate - 0.95).abs() < f64::EPSILON);
        assert_eq!(from_partial.consolidation_interval_hours, 24);
        assert!(from_partial.proposals);
        assert!(from_partial.temporal_enabled);
        assert_eq!(from_partial.write_policy, MemoryWritePolicy::Assist);

        let opted_out: DecayConfig = serde_json::from_str(
            r#"{"temporal_enabled": false, "write_policy": "manual",
                "prompt_recall_boost": false, "relevant_prefetch": false,
                "endpoint_repeat": false, "experience_distillation": false,
                "consolidation_interval_hours": 0, "proposals": false}"#,
        )
        .unwrap();
        assert!(!opted_out.temporal_enabled);
        assert_eq!(opted_out.write_policy, MemoryWritePolicy::Manual);
        assert!(!opted_out.prompt_recall_boost);
        assert!(!opted_out.relevant_prefetch);
        assert!(!opted_out.endpoint_repeat);
        assert!(!opted_out.experience_distillation);
        assert_eq!(opted_out.consolidation_interval_hours, 0);
        assert!(!opted_out.proposals);

        let proposals_only: DecayConfig = serde_json::from_str(r#"{"proposals": false}"#).unwrap();
        assert!(!proposals_only.proposals);
        assert_eq!(proposals_only.consolidation_interval_hours, 24);
    }

    #[test]
    fn test_decay_score_no_decay() {
        let memory = create_test_memory(0.5);
        let config = DecayConfig::default();
        let result = decay_score(&memory, 0.0, &config);
        assert!((result - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_decay_score_one_day() {
        let memory = create_test_memory(1.0);
        let config = DecayConfig::default();
        let result = decay_score(&memory, 1.0, &config);
        // 1.0 * 0.99^1 = 0.99
        assert!((result - 0.99).abs() < 0.001);
    }

    #[test]
    fn test_decay_score_ten_days() {
        let memory = create_test_memory(1.0);
        let config = DecayConfig::default();
        let result = decay_score(&memory, 10.0, &config);
        // 1.0 * 0.99^10 ≈ 0.904
        assert!((result - 0.904).abs() < 0.01);
    }

    #[test]
    fn test_decay_score_thirty_days() {
        let memory = create_test_memory(1.0);
        let config = DecayConfig::default();
        let result = decay_score(&memory, 30.0, &config);
        // 1.0 * 0.99^30 ≈ 0.739
        assert!((result - 0.739).abs() < 0.01);
    }

    #[test]
    fn test_boost_on_recall() {
        let mut memory = create_test_memory(0.5);
        let config = DecayConfig::default();
        boost_on_recall(&mut memory, &config);
        assert!((memory.importance - 0.6).abs() < f64::EPSILON);
        assert_eq!(memory.recall_count, 1);
        assert!(memory.last_recalled_at.is_some());
    }

    #[test]
    fn test_boost_on_recall_caps_at_one() {
        let mut memory = create_test_memory(0.95);
        let config = DecayConfig::default();
        boost_on_recall(&mut memory, &config);
        assert!((memory.importance - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_boost_on_confirm() {
        let mut memory = create_test_memory(0.5);
        let config = DecayConfig::default();
        boost_on_confirm(&mut memory, &config);
        assert!((memory.importance - 0.7).abs() < f64::EPSILON);
        assert_eq!(memory.recall_count, 1);
        assert!(memory.last_recalled_at.is_some());
    }

    #[test]
    fn test_boost_on_confirm_caps_at_one() {
        let mut memory = create_test_memory(0.9);
        let config = DecayConfig::default();
        boost_on_confirm(&mut memory, &config);
        assert!((memory.importance - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_penalize_on_reject() {
        let mut memory = create_test_memory(0.5);
        let config = DecayConfig::default();
        penalize_on_reject(&mut memory, &config);
        assert!((memory.importance - 0.2).abs() < f64::EPSILON);
    }

    #[test]
    fn test_penalize_on_reject_floors_at_zero() {
        let mut memory = create_test_memory(0.1);
        let config = DecayConfig::default();
        penalize_on_reject(&mut memory, &config);
        assert!((memory.importance - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_should_archive_below_threshold() {
        let memory = create_test_memory(0.05);
        let config = DecayConfig::default();
        assert!(should_archive(&memory, &config));
    }

    #[test]
    fn test_should_archive_above_threshold() {
        let memory = create_test_memory(0.5);
        let config = DecayConfig::default();
        assert!(!should_archive(&memory, &config));
    }

    #[test]
    fn test_should_archive_at_threshold() {
        let memory = create_test_memory(0.1);
        let config = DecayConfig::default();
        // At threshold is NOT below threshold, so should not archive
        assert!(!should_archive(&memory, &config));
    }

    #[test]
    fn test_apply_decay_marks_for_archive() {
        let mut memories = vec![MemoryEntry::new(
            "old memory".to_string(),
            MemoryCategory::Fact,
            "test".to_string(),
            0.5,
        )];
        memories[0].id = "old".to_string();
        memories[0].created_at = "2020-01-01T00:00:00Z".to_string(); // Very old
        let config = DecayConfig::default();
        let to_archive = apply_decay(&mut memories, &config);

        // After many years of decay, this should be archived
        assert!(memories[0].archived);
        assert_eq!(to_archive, vec!["old".to_string()]);
    }

    #[test]
    fn test_apply_decay_skips_archived() {
        let mut memories = vec![MemoryEntry::new(
            "archived memory".to_string(),
            MemoryCategory::Fact,
            "test".to_string(),
            0.01, // Very low
        )];
        memories[0].id = "already-archived".to_string();
        memories[0].created_at = "2020-01-01T00:00:00Z".to_string();
        memories[0].archived = true; // Already archived
        let config = DecayConfig::default();
        let to_archive = apply_decay(&mut memories, &config);

        // Should not double-archive
        assert!(to_archive.is_empty());
    }

    #[test]
    fn test_config_serialization_roundtrip() {
        let original = DecayConfig {
            decay_rate: 0.95,
            recall_boost: 0.15,
            confirm_boost: 0.25,
            reject_penalty: 0.35,
            archive_threshold: 0.15,
            max_entries: 500,
            cleanup_interval_hours: 12,
            prompt_char_budget: 6000,
            decision_extraction: DecisionExtractionConfig {
                enabled: false,
                min_importance: 0.6,
            },
            temporal_enabled: true,
            write_policy: MemoryWritePolicy::Assist,
            prompt_recall_boost: true,
            relevant_prefetch: true,
            endpoint_repeat: true,
            experience_distillation: true,
            consolidation_interval_hours: 6,
            proposals: false,
        };
        let json = serde_json::to_string(&original).unwrap();
        let parsed: DecayConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(original, parsed);
    }

    #[test]
    fn test_config_deserialization_with_defaults() {
        // Only specify some fields, rest should be defaults
        let json = r#"{"decay_rate": 0.95}"#;
        let config: DecayConfig = serde_json::from_str(json).unwrap();
        assert!((config.decay_rate - 0.95).abs() < f64::EPSILON);
        assert!((config.recall_boost - 0.1).abs() < f64::EPSILON); // default
        assert!((config.confirm_boost - 0.2).abs() < f64::EPSILON); // default
                                                                    // Absent decision_extraction section falls back to current behavior
        assert!(config.decision_extraction.enabled);
        assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);
    }

    #[test]
    fn test_decision_extraction_config_defaults_and_overrides() {
        let config: DecayConfig = serde_json::from_str("{}").unwrap();
        assert!(config.decision_extraction.enabled);
        assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);

        let config: DecayConfig =
            serde_json::from_str(r#"{"decision_extraction": {"min_importance": 0.5}}"#).unwrap();
        assert!(config.decision_extraction.enabled); // partial section keeps default
        assert!((config.decision_extraction.min_importance - 0.5).abs() < f64::EPSILON);

        let config: DecayConfig =
            serde_json::from_str(r#"{"decision_extraction": {"enabled": false}}"#).unwrap();
        assert!(!config.decision_extraction.enabled);
        assert!((config.decision_extraction.min_importance - 0.85).abs() < f64::EPSILON);
    }

    #[test]
    fn test_config_deserialization_prompt_budget_default_and_override() {
        let config: DecayConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.prompt_char_budget, 6000);
        let config: DecayConfig = serde_json::from_str(r#"{"prompt_char_budget": 12000}"#).unwrap();
        assert_eq!(config.prompt_char_budget, 12000);
    }

    #[test]
    fn test_apply_decay_twice_equals_once() {
        // #1189: the first pass writes the decayed importance AND advances the
        // shared recency anchor. An immediate second pass must be a no-op,
        // for both never-recalled and previously-recalled entries.
        let config = DecayConfig {
            decay_rate: 0.9,
            archive_threshold: 0.0,
            ..DecayConfig::default()
        };
        // Keep the decayed value inside f64's range: a 2020 anchor with a
        // 0.5 rate underflows to 0.0, making "twice == once" pass even when
        // the anchor is never advanced (#1189).
        let two_days_ago = (chrono::Utc::now() - chrono::Duration::hours(49)).to_rfc3339();
        let mut never_recalled = create_test_memory(1.0);
        never_recalled.created_at = two_days_ago.clone();
        let mut recalled = never_recalled.clone();
        recalled.last_recalled_at = Some(two_days_ago);
        let mut memories = vec![never_recalled, recalled];

        apply_decay(&mut memories, &config);
        let once: Vec<f64> = memories.iter().map(|m| m.importance).collect();
        assert!(
            once.iter().all(|v| *v > 0.0 && *v < 1.0),
            "the first pass must decay without underflowing: {once:?}"
        );
        assert!(
            memories.iter().all(|m| m.last_recalled_at.is_some()),
            "every decayed entry must carry an advanced anchor"
        );

        apply_decay(&mut memories, &config);
        let twice: Vec<f64> = memories.iter().map(|m| m.importance).collect();
        assert_eq!(
            once, twice,
            "a second maintenance pass must not compound decay"
        );
    }

    #[test]
    fn test_days_since_anchor_is_fractional_for_subday_elapsed() {
        // #1246: whole-day truncation returned 0 for every anchor <24h old,
        // so sub-daily maintenance intervals never decayed.
        for hours in [1_i64, 7, 23, 49] {
            let mut memory = create_test_memory(1.0);
            memory.created_at = (chrono::Utc::now() - chrono::Duration::hours(hours)).to_rfc3339();
            let days = days_since_anchor(&memory);
            let expected = hours as f64 / 24.0;
            assert!(
                (days - expected).abs() < 0.001,
                "{hours}h anchor must be ~{expected} fractional days, got {days}"
            );
        }

        // Future and unparseable anchors still count as 0 days.
        let mut future = create_test_memory(1.0);
        future.created_at = (chrono::Utc::now() + chrono::Duration::hours(7)).to_rfc3339();
        assert_eq!(days_since_anchor(&future), 0.0);
        let mut unparseable = create_test_memory(1.0);
        unparseable.created_at = "not-a-timestamp".to_string();
        assert_eq!(days_since_anchor(&unparseable), 0.0);
    }

    #[test]
    fn test_apply_decay_subdaily_interval_decays_continuously() {
        // #1246: with `cleanup_interval_hours = 7`, a pass 7h after the
        // previous one must apply `decay_rate^(7/24)`, not skip (0 whole
        // days) or lump a full day's decay.
        let config = DecayConfig {
            decay_rate: 0.9,
            archive_threshold: 0.0,
            cleanup_interval_hours: 7,
            ..DecayConfig::default()
        };
        let mut memory = create_test_memory(1.0);
        memory.created_at = (chrono::Utc::now() - chrono::Duration::hours(7)).to_rfc3339();
        memory.last_recalled_at = Some(memory.created_at.clone());
        let mut memories = vec![memory];

        apply_decay(&mut memories, &config);

        let expected = 0.9_f64.powf(7.0 / 24.0);
        assert!(
            (memories[0].importance - expected).abs() < 0.001,
            "7h elapsed must decay by decay_rate^(7/24)={expected}, got {}",
            memories[0].importance
        );
        assert!(
            memories[0].importance < 1.0 && memories[0].importance > 0.9,
            "sub-daily decay must be partial, not skipped or a full day: {}",
            memories[0].importance
        );
        assert!(
            days_since_anchor(&memories[0]) < 0.001,
            "maintenance must advance the anchor to now"
        );

        // An immediate second pass must not compound another 7h step
        // (tolerance absorbs a sub-second-to-seconds stall between passes).
        let once = memories[0].importance;
        apply_decay(&mut memories, &config);
        assert!(
            (memories[0].importance - once).abs() < 0.001,
            "second pass compounded decay: {once} -> {}",
            memories[0].importance
        );
    }

    #[test]
    fn test_apply_decay_repeated_subdaily_passes_compound_continuously() {
        // #1246: three successive 7h maintenance runs (21h total) must
        // compound to `decay_rate^(21/24)`. Whole-day truncation left the
        // importance at 1.0 because every pass saw 0 whole days.
        let config = DecayConfig {
            decay_rate: 0.9,
            archive_threshold: 0.0,
            cleanup_interval_hours: 7,
            ..DecayConfig::default()
        };
        let mut memories = vec![create_test_memory(1.0)];

        for _ in 0..3 {
            // Simulate the next run occurring 7h after the previous anchor.
            memories[0].last_recalled_at =
                Some((chrono::Utc::now() - chrono::Duration::hours(7)).to_rfc3339());
            apply_decay(&mut memories, &config);
        }

        let expected = 0.9_f64.powf(21.0 / 24.0);
        assert!(
            (memories[0].importance - expected).abs() < 0.001,
            "three 7h passes must compound to decay_rate^(21/24)={expected}, got {}",
            memories[0].importance
        );
    }
}
