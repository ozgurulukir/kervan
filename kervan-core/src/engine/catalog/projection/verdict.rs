//! Verdict models and operational modes for freshness projections.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::engine::catalog::policy::{FreshnessPolicy, FreshnessStatus};

/// Tristate status for a projection verdict (Salsa-inspired Red-Green model).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerdictKind {
    /// Known Fresh ($O(1)$ fast path).
    Green,
    /// Stale or dirty input, needs lazy re-evaluation.
    Yellow,
    /// Known Stale ($O(1)$ fast path).
    Red,
}

/// Evaluated freshness verdict with timestamp and generation counter.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub kind: VerdictKind,
    pub status: FreshnessStatus,
    pub evaluated_at: DateTime<Utc>,
    pub generation: u64,
    /// Inputs the verdict was evaluated against. The warm path is only valid
    /// for the same content, workspace root and policy; otherwise a Green
    /// verdict would vouch for bytes that were never checked.
    pub content_hash: String,
    pub workspace_root: PathBuf,
    pub policy: FreshnessPolicy,
}

impl Verdict {
    pub fn new(kind: VerdictKind, status: FreshnessStatus, generation: u64) -> Self {
        Self {
            kind,
            status,
            evaluated_at: Utc::now(),
            generation,
            content_hash: String::new(),
            workspace_root: PathBuf::new(),
            policy: FreshnessPolicy::default(),
        }
    }

    /// Record the input identity this verdict was computed for.
    pub fn with_inputs(
        mut self,
        content_hash: &str,
        workspace_root: &Path,
        policy: &FreshnessPolicy,
    ) -> Self {
        self.content_hash = content_hash.to_string();
        self.workspace_root = workspace_root.to_path_buf();
        self.policy = policy.clone();
        self
    }

    pub fn is_fresh(&self) -> bool {
        self.kind == VerdictKind::Green
    }

    pub fn is_stale(&self) -> bool {
        self.kind == VerdictKind::Red
    }

    pub fn needs_recheck(&self) -> bool {
        self.kind == VerdictKind::Yellow
    }
}

/// Operational mode of the freshness projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionMode {
    /// On-demand evaluation for CLI tools without background watching.
    OnDemand,
    /// Reactive evaluation with background filesystem watcher for daemon runtime.
    Reactive,
}
