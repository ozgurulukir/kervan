## Summary

Implements issue #135 — mailbox slice 2 (logical session): ThreadStore grouping by root correlation_id (reply_to chains, message_id dedup, LRU thread bounds), ContextHandoffPayload schema + materializer, ThreadRehydrator with FitPlan bounded-prompt compaction ladder, LogicalSessionManager bound to AgentMailbox (slice-1 wake behavior byte-identical when unbound).

## Design decisions

- FitPlan compaction ladder: full → head+recent w/ summarized middle → shrinking artifact caps → shed old turns → hard clamp with notice; bounded prompt guaranteed.
- Stale-ref artifacts DROPPED at rehydration; unknown refs kept as fresh pointers (matches slice-1 drain gate).
- Determinism: turns sorted by (created_at, message_id); delivery dedup by message_id.
- Payload-is-data DLP invariant: everything scrubbed; malformed hand-offs degrade to raw transcript data, never crash.

## Test evidence

cargo test --lib mesh:: -- --test-threads=2 → 74 passed, 0 failed (multi-turn offline exchange w/ per-turn rehydration, stale-ref drop, 200-turn bounded compaction, malformed-handoff degradation, scrubbing, determinism, bounds) · cargo clippy --lib -- -D warnings → clean · cargo test full suite → zero failures.

## Audit findings + resolutions

Test module never compiled prior (only cargo check had been run): E0599 missing use sha2::Digest (fixed) · E0382 versions moved (clone) · turn-4 assertion/data mismatch (test data made uniform) · clippy unnecessary_sort_by (sort_by_key + Reverse).

## Follow-ups (explicit, out of scope)

Daemon binding of set_logical_sessions + catalog/CAS materializer (seam exists) · INTERNALS.md §10 bullet · disk-backed persistence · real-TCP e2e variant.

Closes #135
