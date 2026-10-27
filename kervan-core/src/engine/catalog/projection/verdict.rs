//! Verdict models and operational modes for freshness projections.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::engine::catalog::policy::FreshnessStatus;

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
}

impl Verdict {
    pub fn new(kind: VerdictKind, status: FreshnessStatus, generation: u64) -> Self {
        Self {
            kind,
            status,
            evaluated_at: Utc::now(),
            generation,
        }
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
