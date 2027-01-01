# Tool-Use Pairing & Event Delivery

[Home](../../README.md) > [internals](./README.md) > **Tool-Use Pairing & Event Delivery**

## Tool-Use / Tool-Result Pairing Hygiene

A user message whose `tool_result` has no matching assistant `tool_use` (and
the reverse) is rejected by the API, so pairing is repaired at two stages:

| Stage                 | Where                              | Action                                                                                                                                                                       |
| --------------------- | ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **History load**      | `cleanup_incomplete_tool_calls()`  | Strips results whose call vanished (older-format transcripts, manual edits) and converts string-content user turns to block arrays, stubbing unrecoverable results as errors |
| **Before every call** | `validate_and_fix_tool_messages()` | Re-checks with the same predicate and drops anything still unpaired, so malformed sequences never reach the API                                                              |

Both stages share one orphan definition (`collect_tool_ids` +
`strip_orphan_tool_result_blocks`), so a result can never be orphaned by one
stage's cut and rescued by the other's rule.

## Event Delivery and Terminal Hand-Off

Stream events reach a client connection through two paths: the turn's
drain task writes them directly to the submitting connection, and a
per-client broadcast task forwards the shared broadcast channel to every
_other_ connected client. The broadcast task skips events while the
submitter lock is held — but the lock is released after the drain's final
disk sync, so without extra bookkeeping the broadcast task could observe a
terminal `Result`/`Error` event _after_ the release and write it a second
time. Clients that send one answer per terminal event (chat gateways)
would then show the assistant message twice.

The fix is deterministic: the drain arms a per-client terminal hand-off
flag _before_ broadcasting a terminal event, and the receiving broadcast
task consumes the flag instead of writing. Because the flag is always set
before the event can enter the broadcast channel, delivery is decided by
ordering, never by timing. `clearSession` follows the same
conversation-scoped discipline: it empties the in-memory messages,
truncates the JSONL transcript and writes a fresh snapshot, while
long-term memory files (`{id}.memory.md`, the shared memory store) stay
intact.

## Terminal Query Status

A finished run reports exactly one terminal `QueryStatus` wire value:
`complete`, `partial`, `max_turns`, `aborted`, or `error`. `partial` means
the run ended while the last result for at least one tool attempt was still
an error or a refusal that no later same-attempt success resolved — the
final answer must not claim that work succeeded, and headless consumers
must not read the run as fully done. The loop re-states those failures to
the model at the summary step before reporting `partial`.

Previous: [Data Flow Summary](data-flow.md) | [Index](./README.md) | Next: [Tool Execution Pipeline](tool-execution.md)
