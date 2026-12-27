# Data Flow Summary

[Home](../../README.md) > [internals](./README.md) > **Data Flow Summary**

## Contents

- [Data Flow Summary](#data-flow-summary)

## Data Flow Summary

```
User Input
    │
    ▼
main.rs (loads skills + memory + evolution → append_system_prompt)
    │
    ▼
QueryEngine.submit_message_with_attachments()
    ├── Token budget check → auto-compact if needed
    │     ├── session_memory_compact()  (free)
    │     └── compact_messages()        (1 API call, cache-safe)
    │
    └── tokio::spawn(run_query_loop)
          │
          ▼  Per Turn:
          ├── micro_compact()              (every turn, free)
          ├── Budget status check          → may trigger compaction
          ├── build_system_prompt()        → static cached prefix (5 layers)
          ├── build_dynamic_reminder()     → inject into last user message
          ├── FallbackController           → model selection
          │     ├── 429 → retry / fallback
          │     ├── 5xx → retry / fallback
          │     └── context_overflow → compact + retry
          ├── validate_and_fix_tool_messages() → strip unpaired blocks
          ├── UnifiedClient.stream()       → Anthropic or OpenAI
          ├── Tool execution               → emit events
          ├── SessionMemory.should_update() → update summary if interval met
          └── TranscriptWriter.append()    → persist to JSONL
                │
                ▼  Session Close:
          EvolutionEngine.on_session_close()
                ├── Write session_summaries.jsonl
                ├── Write pending_review.json  (→ next session)
                └── Skill extraction if applicable
```

**Loop config assembly (#962):** `submit_message_with_attachments()` no longer
hand-copies engine state into `QueryLoopConfig`. It calls
`QueryLoopConfig::from_engine(&engine, PerQueryParams { initial_budget })`
(`engine/query_engine/loop_config.rs`), which owns the excluded-tools snapshot
(registry or static list), the live memory/evolution prompt-fragment join
(evolution nudges consumed interactively only), and service unpacking. The
caller keeps only the #439 initial-budget nulling. The nine daemon-injected
services (telemetry, evolution, tool health, file cache, tool result store,
memory store, permission bridge, sessions dir, project instructions loader)
ride `QueryEngineConfig` as one `EngineServices` bundle; headless constructors
build it via
`EngineServices::from_kit(&kit)`, overriding `permission: None` for
cron/background-task engines that must fail closed. `QueryEngineConfig` and
`QueryLoopConfig` remain separate structs — the loop config carries per-query
snapshots (recent messages, budget, expanded tools) the engine config must not.

**Tool-health accounting (#1400):** only genuine tool malfunctions move the
health failure counters — spawn failures, timeouts, signal deaths, and
internal errors reach the tracker as `Normal` results with `is_error`.
Aborted turns, health-blocked dispatches, and policy refusals (`Refused`:
input validation, permission denies, read-only trust scope, operator decline,
and tool-internal boundary checks reported as `ToolError::Refused` from
`call`) record neither a failure nor a success, so repeated guardrail
refusals cannot degrade or disable the tool they guard; remote refusals carry
the same classification inside the attested payload. A shell command's
non-zero exit code is the command's outcome, not a malfunction: the shell
tool reports success with `exit_code` in the payload the model sees. Health
records are keyed by canonical tool name, so the `bash`/`sh`/`pwsh` aliases
and historical `Bash` rows share the `Shell` record (merged at boot and
pruned from the persisted state on save, so restarts never re-count them).
Thresholds are unchanged (degrade at 3, disable at 6 consecutive failures,
30-minute recovery).

**Grace enforcement + rules snapshot (#1198):** the 100% iteration grace and
the cost/token budget grace are enforced, not advisory — tool calls in a grace
response are dropped and the query completes with the grace text. Grace and
hard-stop decisions key on `turn_count` alone (the 70%/90% warnings still key
on the monotonic attempt count), so a 429/5xx retry on the grace call retries
the grace call instead of consuming it. `recent_messages_for_rules` holds only
the last 10 messages (the consumer's window): the main loop refreshes it per
API attempt, reactive compaction refreshes it at compact time, and snapshots
slice the tail instead of cloning the whole history.

**Gateway routing:** when the resolved base URL host is `opencode.ai` (or a
subdomain), `UnifiedClient` stamps `x-opencode-session` with the query's
session id so the gateway can pin the conversation to one upstream and keep
its prompt cache warm. Auxiliary calls without a conversation (for example
connection pre-warm) reuse a client-stable UUID. The id is header-only and is
never serialized into the request body; other providers never receive it.

**Provider dialects (`api/protocol.rs` + per-provider adapters):** the shared
protocol types live in `api/protocol.rs`; `api/anthropic_client.rs` sends them
as-is and `api/openai_client.rs` translates to the OpenAI-compatible wire
shape, gating dialect details on the endpoint and model: reasoning models
(o-series, GPT-5) get `max_completion_tokens` and the `developer` role,
DeepSeek models replay `reasoning_content` (present even when empty) on
direct endpoints, OpenRouter replays plaintext `reasoning` — endpoint checks
win over model checks, so a DeepSeek model served by OpenRouter uses
`reasoning` — and OpenRouter `reasoning_details` entries (text/summary/
encrypted + signature) are preserved verbatim on the internal thinking
block (`ContentBlock::Thinking.reasoning_details`, #1055) and replayed
as-is on OpenRouter instead of the plaintext field; the Anthropic adapter
strips the field before sending, and other endpoints keep plaintext
replay. The Anthropic-shaped `thinking` budget maps to
`reasoning.max_tokens` (OpenRouter) or a budget-banded `reasoning_effort`
(OpenAI reasoning models). Tool-only assistant turns carry a single-space
`content` for strict providers, and tool-result failures are marked in-band
(`[Tool execution failed]`) because the OpenAI `tool` role has no `is_error`
flag. A mid-stream top-level provider `error` chunk surfaces as a stream
error; when nothing has streamed yet the ingest layer classifies 5xx/429
stream errors as retryable (the #560 truncated-stream path) instead of
failing the query outright.
The body stream is bounded by `api_timeout_secs` (default 300s) as a hard
whole-body safety ceiling — header acquisition uses the same budget in
`failover.rs` — enforced inside ingest (`StreamIngest::Timeout`) rather than
only around the ingest future. A phase watchdog warns once per phase before the
ceiling: `no_bytes` (no SSE events), `events_without_token` (frames flow but no
assistant token), and `slow_body` (tokens flowed, then the stream idled), and
the timeout path logs the phase it died in; a token that arrived before timeout
is kept as `first_token_ms` so the terminal `stream_timeout` row still carries
TTFT (#1167). Ingest accumulates started blocks on a stack
routed by index then kind, because OpenAI-compatible gateways interleave
block types within a turn (opencode-go emits an encrypted
`reasoning_details` delta after the tool-call block has started):
a single current-block slot used to drop the tool call underneath the
interleaved thinking block, ending the turn `tool_use` with no tool
block to run (#1078). Encrypted-only thinking deltas carry no readable
text, so they accumulate their details for replay without emitting an
empty thinking chunk (web surfaces rendered those as "Thinking...
(0 tok)") or counting as emitted output for truncated-stream retries.
Blocks still open at `message_stop` are finalized in start order
instead of being dropped, so a gateway that omits a block stop cannot
lose a tool call the same way. An empty text delta neither marks the turn
as having emitted output nor sends an empty assistant chunk, and an
`input_json_delta` with no started tool block is dropped as a phantom
instead of materializing a tool call (#1080). Ingest also bounds
accumulation per turn (#1183): 1 MiB per text/thinking/tool-input block,
64 open blocks, and 16 MiB total; overflow is a fatal `stream_too_large`
ingest error, never silent truncation. Phantom, malformed, and
empty-buffer tool calls surface as a fatal `dropped_tool_call` error
(with a visible Error event) instead of running with fabricated `{}`
arguments or completing silently — an explicit `{}` buffer still
executes. Chunk sends race abort/timeout like stream reads, so a stalled
consumer cannot wedge ingest past the abort signal or body ceiling;
terminal events from ingest are best-effort `try_send`. Each thinking block keeps
at most 64 `reasoning_details` entries and captures the Anthropic
`signature_delta` onto the thinking block
(`ContentBlock::Thinking.signature`, #1055) — replayed verbatim on the
Anthropic wire and stripped by the OpenAI adapter, whose wire shape has
no signature slot; token estimates count
the serialized details instead of the mirrored `thinking` text so
readable reasoning is not double-counted (#1075, #1080). Internally
(#1055 slices 2+3) the adapter builds each request through a per-turn
`OpenAiTurn` builder (dialect flags precomputed once per request) and
normalizes SSE chunks into provider-native events before emitting
`ApiStreamEvent`s at the stream boundary; the wire shapes above are
unchanged. (`protocol.rs` itself is not shrunk further (#1055 slice 4,
dropped by decision): `ApiClientConfig`, `CreateMessageRequest`, and
`ApiStreamEvent` remain the single engine-facing surface both adapters
serve, because ingest consumes one event shape for every backend —
splitting the event type per provider would fork ingest for no
wire-visible gain, and the two adapters already own their wire dialects
internally.)

The Anthropic SSE parser accepts both LF (`\n\n`) and CRLF (`\r\n\r\n`) event
framing and flushes a complete final event that arrives without a trailing
separator when the byte stream ends (#1196); a data line cut mid-JSON is
dropped rather than surfaced as a parse error, and `[DONE]` / event-type lines
stay swallowed; a complete provider error object at EOF surfaces as a stream
error instead of ending the turn silently. The OpenAI SSE parser flushes
its trailing separator-less event the same way at EOF (#1253): a complete
final chunk — usage, `finish_reason`, `[DONE]`, or a provider error
object — is translated exactly as a delimited chunk, a data line cut
mid-JSON is dropped, and a bare EOF still stays non-terminal unless a
`finish_reason` was seen, so a truncated answer still signals ingest to
retry (#560). OpenAI usage chunks forward `prompt_tokens_details.cached_tokens`
(or the `input_tokens_details` spelling, since no captured chunk settles which
dialect a gateway uses) as `cache_read_input_tokens` on the emitted
`message_delta` usage, which ingest passes to the cost tracker. OpenAI's
`prompt_tokens` already includes cached tokens, so the emitted `input_tokens`
is the uncached remainder: the two buckets stay disjoint and the cost tracker
charges each token once instead of charging cached tokens at both rates.

Framed SSE blocks translate each `data:` line individually (OpenAI #1303,
Anthropic #1314). A per-line `ApiError::ParseError` is recoverable: ingest logs a
payload-free `WARN` (`Skipping unparseable SSE event line`) and continues with the
valid sibling deltas, so one corrupt line does not fail the turn on either
provider. Frame-buffer overflow stays a distinct fatal `ApiError::SseFrameOverflow`,
and provider error objects and other API errors remain fatal after
`WireScrubber` scrubbing. The EOF fragment rule (#1196/#1253) is unchanged.

**Promise guard:** a text-only turn that executed nothing used to complete
the query, stranding the user at "continue". The loop now nudges once per
query when the situation says work is pending — the previous tool turn
failed, a short first-turn reply to a non-question prompt (question
detection reads both string and text-block user turns and skips meta/tool
continuations), or a short mid-task reply while open items remain in the
workspace todo store (`<cwd>/.kervan/todo.json`, the same store
`TodoWriteTool` writes; no todo source on a surface fails closed to the
first two triggers) — and the system prompt carries the matching
self-check. Two precision bounds keep the heuristic triggers from
spending the one-shot on legitimate replies (#1056, #1061): the
first-turn trigger stays silent for trivial openers (ultra-short user
prompt, or a short prompt answered with a question back — `hi` →
"Hello! How can I help you today?" completes in one turn; a trailing
closer, quote or emoji after the `?` still counts, but markdown syntax
does not — #1074), and the
mid-task trigger only counts todos from a store written during the
current query (mtime at/after query start), so leftovers from an
earlier query in the same cwd never fire it. The injected correction
is trigger-aware: the error trigger asserts the failed call, the
heuristic triggers use softer wording with a final-answer exit. Compaction summaries preserve unfinished commitments so the
nudge context survives a compact. Every firing is measured (#1058): the
retry turn's `turns` row carries `nudge_trigger`
(`error`/`first_turn`/`mid_task_pending`), `nudge_text_chars`,
`nudge_user_is_question`, and `retry_had_tool_call`, and a firing still
pending when the query terminates flushes onto the terminal row with
`retry_had_tool_call = false` — so `telemetryStats` aggregates firings by
trigger and retry-tool count, shown by `kervan telemetry` and
`/evolution stats`.

Previous: [MCP Client](mcp-client.md) | [Index](./README.md) | Next: [Tool-Use Pairing & Event Delivery](tool-result-hygiene.md)
