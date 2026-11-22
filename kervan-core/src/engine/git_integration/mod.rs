//! Git integration module — PR management, branch operations,
//! and conflict detection/resolution.
//!
//! # Sub-modules
//! - `types` — Shared data types (PrInfo, BranchInfo, ConflictInfo)
//! - `pr` — Pull request creation/listing via GitHub CLI (`gh`)
//! - `branch` — Branch create/switch/sync/cleanup/list
//! - `conflict` — Merge/rebase conflict detection and resolution

pub mod branch;
pub mod conflict;
pub mod pr;
pub mod types;

// Re-export all public types for convenient access

// Shared test-only lock: tests that mutate the process-global working
// directory (`std::env::set_current_dir`) must serialize against each other,
// otherwise parallel test threads race and observe the wrong cwd.
#[cfg(test)]
pub(crate) static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
