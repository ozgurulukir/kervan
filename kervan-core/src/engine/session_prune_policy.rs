//! Retention windows, cadence and live-transcript limit for session maintenance.

use std::time::Duration;

use super::session_persistence::{DEFAULT_ARCHIVE_AGE_DAYS, DEFAULT_ARCHIVE_MAX_DAYS};
use super::session_transcript_maintenance::{
    normalize_transcript_max_bytes, DEFAULT_TRANSCRIPT_MAX_BYTES,
};
use crate::config::KervanConfig;

/// Cadence of the retention pass when `session_prune_interval_hours` is unset.
pub const DEFAULT_PRUNE_INTERVAL_HOURS: u64 = 6;

/// Upper bound on the retention window (10 years). Anything larger is a typo,
/// and it would overflow the archiver's `i64` day arithmetic.
pub const MAX_RETENTION_DAYS: u64 = 3_650;

/// Sentinel client id used to reserve an idle live session's submitter slot
/// during transcript compaction. Real clients start at id 1, so it can never
/// collide with a connected submitter.
pub(super) const MAINTENANCE_SUBMITTER: u64 = u64::MAX;

/// Retention window, cadence, and live-transcript bound, all from global config only.
///
/// `session_retention_days`, `session_prune_interval_hours`,
/// `session_archive_max_days` and `session_transcript_max_bytes` are absent
/// from `PROJECT_OVERRIDABLE_KEYS`, so a workspace config cannot rewrite the
/// daemon's limits over its own state root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunePolicy {
    /// Rows inactive for more than this many days leave the index.
    pub after_days: u64,
    /// Time between passes.
    pub interval: Duration,
    /// Archived generations older than this are deleted from `archive/`.
    pub archive_max_days: u64,
    /// Live `.jsonl`/`.json` session artifacts above this many bytes are
    /// compacted on the same pass (#1171).
    pub transcript_max_bytes: u64,
}

impl Default for PrunePolicy {
    fn default() -> Self {
        Self {
            after_days: DEFAULT_ARCHIVE_AGE_DAYS,
            interval: Duration::from_secs(DEFAULT_PRUNE_INTERVAL_HOURS * 3600),
            archive_max_days: DEFAULT_ARCHIVE_MAX_DAYS,
            transcript_max_bytes: DEFAULT_TRANSCRIPT_MAX_BYTES,
        }
    }
}

impl PrunePolicy {
    /// Read the policy from the merged config.
    pub fn from_config(config: &KervanConfig) -> Self {
        Self::with_transcript_limit(
            config.session_retention_days,
            config.session_prune_interval_hours,
            config.session_archive_max_days,
            config.session_transcript_max_bytes,
        )
    }

    /// Build a policy from raw config values. A zero in any slot is a
    /// misconfiguration, not an instruction: `0` days would archive every row
    /// with any age at all (or delete the whole archive), and `0` intervals
    /// would spin. Each degrades to its documented default, and a window beyond
    /// [`MAX_RETENTION_DAYS`] is clamped down — an absurd `u64` would otherwise
    /// reach the archiver's date arithmetic as a negative duration and archive
    /// everything.
    pub fn new(after_days: u64, interval_hours: u64, archive_max_days: u64) -> Self {
        Self::with_transcript_limit(
            after_days,
            interval_hours,
            archive_max_days,
            DEFAULT_TRANSCRIPT_MAX_BYTES,
        )
    }

    /// As [`Self::new`], with an explicit live-transcript byte limit.
    pub fn with_transcript_limit(
        after_days: u64,
        interval_hours: u64,
        archive_max_days: u64,
        transcript_max_bytes: u64,
    ) -> Self {
        let default = Self::default();
        let after_days = if after_days == 0 {
            default.after_days
        } else {
            after_days.min(MAX_RETENTION_DAYS)
        };
        let archive_max_days = if archive_max_days == 0 {
            default.archive_max_days
        } else {
            archive_max_days.min(MAX_RETENTION_DAYS)
        };
        let interval_secs = if interval_hours == 0 {
            default.interval.as_secs()
        } else {
            interval_hours.saturating_mul(3600)
        };
        Self {
            after_days,
            interval: Duration::from_secs(interval_secs),
            archive_max_days,
            transcript_max_bytes: normalize_transcript_max_bytes(transcript_max_bytes),
        }
    }
}
