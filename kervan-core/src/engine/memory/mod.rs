//! Memory management module.
//!
//! This module provides long-term memory storage and retrieval for Kervan.
//! It includes:
//! - `MemoryStore`: Persistent storage for facts, preferences, decisions, and distilled experiences
//! - `DecayConfig`: Configuration for memory importance decay
//! - `DecisionExtractionConfig`: Configuration for auto-decision extraction
//! - `MemoryArchive`: Storage for archived low-importance memories
//! - `decay`: Automatic importance scoring and archival functions
//! - `archive`: Archive management for low-importance memories
//! - `cleanup`: Periodic cleanup scheduler for memory maintenance

pub mod archive;
pub mod audit;
pub mod cleanup;
pub mod clusters;
pub mod consolidation;
pub mod decay;
#[cfg(test)]
#[path = "eval_tests.rs"]
mod eval_tests;
pub mod extractor;
pub mod incidents;
pub(crate) mod journal;
pub mod links;
pub mod merged_prompt;
pub mod prompt_memory;
pub mod proposals;
pub mod registry;
pub mod search;
pub mod store;
mod store_consolidation;
mod store_persist;
mod store_proposals;
mod store_reload;
mod store_upsert;
mod store_write;
pub mod temporal;
pub mod write;

// Re-export commonly used types for convenience
pub use archive::MemoryArchive;
pub use cleanup::MemoryCleanupScheduler;
pub use decay::{apply_decay, DecayConfig, DecisionExtractionConfig};
pub use extractor::{
    decision_provenance_urn, decision_provenance_urn_from_entry,
    process_and_upsert_deliverable_decisions, DecisionExtractor, DecisionPersistSummary,
    ExtractedDecision,
};
pub use incidents::{EpisodicIncident, IncidentFlapFilter, IncidentSeverity, IncidentSynthesizer};
pub use links::{provenance_link_key, ScoredSearch, LINK_WEIGHT};
pub use merged_prompt::{
    build_merged_prompt_memory, project_prompt_char_budget, MergedPromptMemory,
    PROJECT_PROMPT_CHAR_BUDGET,
};
pub use prompt_memory::{
    latest_user_query, PromptFragment, PromptMemory, RelevantPrefetch,
    RELEVANT_PREFETCH_CHAR_BUDGET, RELEVANT_PREFETCH_MIN_SCORE,
};
pub use proposals::{
    ConsolidationProposal, IdleGate, ProposalKind, ProposalQueue, ProposalStatus,
    SessionRegistryIdleGate,
};
pub use registry::MemoryStoreRegistry;
pub use search::{
    entry_score, query_terms, score_entries, score_entries_with_links, score_entries_with_temporal,
};
pub use store::{parse_category, MemoryCategory, MemoryEntry, MemoryStore};
pub use store_reload::{reload_succeeded, StoreReloadOutcome};
pub use temporal::{derive_topic_key, is_active};
pub use write::{MemoryWritePolicy, WriteOutcomeKind};
