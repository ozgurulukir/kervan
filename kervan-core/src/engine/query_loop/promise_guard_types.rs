//! Promise-guard trigger vocabulary (#1058, #1059): which structural
//! condition fired, and whether unfinished work is visible to the caller.
//! Split out of `turn_retry_state` so that file stays under the length
//! ratchet; the wire spellings are the `turns.nudge_trigger` values.

/// Which structural condition fired the promise guard (#1058, #1059).
/// Recorded verbatim in telemetry so firing rates stay observable per
/// trigger; the wire spellings are the `turns.nudge_trigger` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromiseNudgeTrigger {
    /// The previous tool turn produced an error result.
    Error,
    /// Short first-turn reply to a non-question prompt.
    FirstTurn,
    /// Mid-task short text-only reply while open todo items remain.
    MidTaskPending,
}

impl PromiseNudgeTrigger {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::FirstTurn => "first_turn",
            Self::MidTaskPending => "mid_task_pending",
        }
    }
}

/// Whether unfinished work is visible to the caller (#1059). The query loop
/// derives this from the workspace todo store; `Unavailable` means no
/// pending-work source exists on this surface, so the mid-task path stays
/// off (fail-closed to pre-#1059 behaviour) instead of guessing from prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingWork {
    /// Consulted only on the mid-task path; first-turn and error triggers
    /// never look at this variant.
    NotApplicable,
    /// No open items — a mid-task text-only turn is a final answer.
    Empty,
    /// Open items remain (count is telemetry colour, not a threshold).
    Items(u32),
    /// No pending-work source for this surface.
    Unavailable,
}
