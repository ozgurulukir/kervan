// Pure pre-query compaction policy (#964).
//
// The cascade that used to live inline in `submit_message_with_attachments`
// (query_engine.rs) — decide whether to API-compact before a query, fall
// back to session-memory compaction, or emergency tail-trim — is now a
// pure function over already-computed facts, so the three-tier fallback
// policy is table-testable without tokio or HOME swapping. The caller
// computes the token estimate under its single lock, derives
// `SessionMemoryState`, calls `plan_pre_query_compact`, then executes the
// returned plan; the lock is never held across planning or execution.

/// Minimum history length before pre-query compaction is considered at all:
/// at or below this many messages there is nothing worth summarizing.
pub const MIN_MESSAGES_TO_COMPACT: usize = 5;

/// Largest history the API-summary compact may run on. Above this the
/// summary call itself becomes the latency problem (a resumed session can
/// carry thousands of messages), so the no-API-call fallbacks take over.
pub const API_COMPACT_MAX_MESSAGES: usize = 500;

/// Messages kept by the emergency tail-trim when neither fallback applies.
pub const EMERGENCY_TAIL_KEEP: usize = 100;

/// Availability of session-memory compaction input, derived by the caller
/// (it owns the `SessionMemory` handle and its lock-free accessors).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMemoryState {
    /// No session memory configured.
    None,
    /// Session memory exists and has usable content.
    Available,
    /// Session memory exists but has no usable content yet.
    Unavailable,
}

/// What the pre-query step should do before the query loop starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactPlan {
    /// Leave history untouched.
    Skip,
    /// API-summary compact (`QueryEngine::compact`).
    Compact,
    /// `session_memory_compact` over a copy of history.
    SessionMemory,
    /// Keep only the last `EMERGENCY_TAIL_KEEP` messages.
    TailTrim,
}

/// Decide the pre-query compaction action from already-computed facts.
///
/// `token_threshold_exceeded` is the caller's `should_compact_given`
/// estimate check (context window × threshold ratio) — deliberately not
/// the raw estimate, which cannot decide without the window/ratio.
///
/// Tier order, matching the historical inline cascade exactly:
/// history at/below `MIN_MESSAGES_TO_COMPACT` or threshold not exceeded →
/// `Skip`; up to `API_COMPACT_MAX_MESSAGES` → `Compact`; above that →
/// `SessionMemory` when available, else `TailTrim`.
pub fn plan_pre_query_compact(
    msg_count: usize,
    token_threshold_exceeded: bool,
    session_memory: SessionMemoryState,
) -> CompactPlan {
    if !token_threshold_exceeded || msg_count <= MIN_MESSAGES_TO_COMPACT {
        return CompactPlan::Skip;
    }
    if msg_count <= API_COMPACT_MAX_MESSAGES {
        return CompactPlan::Compact;
    }
    match session_memory {
        SessionMemoryState::Available => CompactPlan::SessionMemory,
        SessionMemoryState::None | SessionMemoryState::Unavailable => CompactPlan::TailTrim,
    }
}

#[cfg(test)]
mod tests {
    use super::CompactPlan::*;
    use super::SessionMemoryState::*;
    use super::*;

    #[test]
    fn planner_table_covers_every_tier_and_boundary() {
        // (msg_count, threshold_exceeded, session_memory, expected)
        let cases = [
            // Threshold not exceeded: never compact, whatever the history.
            (0, false, None, Skip),
            (6, false, Available, Skip),
            (501, false, Available, Skip),
            (10_000, false, None, Skip),
            // At/below the minimum-history gate: nothing to summarize.
            (0, true, Available, Skip),
            (MIN_MESSAGES_TO_COMPACT, true, Available, Skip),
            (MIN_MESSAGES_TO_COMPACT, true, None, Skip),
            // API-compact tier: first size above the gate through the cap,
            // regardless of session-memory state.
            (MIN_MESSAGES_TO_COMPACT + 1, true, None, Compact),
            (MIN_MESSAGES_TO_COMPACT + 1, true, Available, Compact),
            (MIN_MESSAGES_TO_COMPACT + 1, true, Unavailable, Compact),
            (API_COMPACT_MAX_MESSAGES, true, Available, Compact),
            // Above the API cap: session memory when available...
            (API_COMPACT_MAX_MESSAGES + 1, true, Available, SessionMemory),
            (10_000, true, Available, SessionMemory),
            // ...otherwise emergency tail-trim.
            (API_COMPACT_MAX_MESSAGES + 1, true, Unavailable, TailTrim),
            (API_COMPACT_MAX_MESSAGES + 1, true, None, TailTrim),
            (10_000, true, None, TailTrim),
        ];
        for (msg_count, exceeded, sm, expected) in cases {
            assert_eq!(
                plan_pre_query_compact(msg_count, exceeded, sm),
                expected,
                "msg_count={msg_count} exceeded={exceeded} sm={sm:?}"
            );
        }
    }

    #[test]
    fn planner_thresholds_are_the_historical_constants() {
        // Pins the values the inline cascade used before extraction (#964):
        // `len > 5`, `<= 500`, keep-last-100.
        assert_eq!(MIN_MESSAGES_TO_COMPACT, 5);
        assert_eq!(API_COMPACT_MAX_MESSAGES, 500);
        assert_eq!(EMERGENCY_TAIL_KEEP, 100);
    }
}
