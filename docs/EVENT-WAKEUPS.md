# Event-Driven Wake-Ups

Wake subscriptions turn daemon events into fresh agent sessions. Instead of
polling ("schedule a cron job that checks whether the team finished"), a
subscription says "when this event fires, run this prompt in a new session"
— and the result is broadcast to every connected client, exactly like cron
results.

## How it works

1. A daemon event fires — a team reaching terminal state, a background task
   finishing, an artifact being cataloged, a cron job ending, or an inbound
   webhook.
2. Every enabled subscription whose event pattern matches is evaluated
   against the guardrails (rate limit, dedup, quiet hours, concurrency cap).
3. A matching subscription spawns a fresh headless query session
   (`wake-<id>`) carrying the subscription prompt plus the event payload as
   context. It runs with the same tools and fail-closed permission posture
   as a cron job.
4. The session's final text is broadcast to all clients as a `wake_result`
   notification and recorded in the wake history.

Subscriptions persist in `~/.kervan/wake.json` and survive daemon
restarts.

## Event kinds

| Kind                       | Fired when                                                                                      |
| -------------------------- | ----------------------------------------------------------------------------------------------- |
| `team.completed`           | a team dispatch (parallel / sequence / DAG) reaches its terminal state, including budget deaths |
| `task.completed`           | a `TaskTool` background task finishes (success or failure; aborted tasks stay silent)           |
| `artifact.created`         | the catalog registers a new artifact deliverable                                                |
| `artifact.updated`         | a cataloged artifact is refreshed                                                               |
| `cron.job_finished`        | a cron job run ends (text included in the payload)                                              |
| `webhook`                  | an authenticated `POST /wake/<name>` hits the webhook listener                                  |
| `mailbox.message_received` | the mesh agent mailbox drains one or more inbox envelopes (payload is framed as untrusted data) |

## Event patterns

A subscription's `event_pattern` is a comma-separated list:

- exact kind — `team.completed`
- prefix wildcard — `task.*` matches every task event
- `*` — every event

## Guardrails

Every wake passes the same stack, so chatty event sources cannot become
wake storms:

- **Rate limit** — minimum seconds between two fires of one subscription
  (`min_interval_secs` per subscription, `wake.default_min_interval_secs`
  as the daemon default).
- **Dedup window** — identical event summaries within
  `dedup_window_secs` are skipped.
- **Quiet hours** — `quiet_hours: "23:00-07:00"` (UTC, may span midnight)
  skips events inside the window.
- **Concurrency cap** — at most `wake.max_concurrent` wake sessions run at
  once; excess events are skipped (and recorded), not queued.
- **Budget** — each wake session is capped at `wake.max_turns` turns and
  `wake.max_cost_usd` USD.

Every fire and every skip lands in the in-memory wake history (capped at
`wake.history_limit`), visible via `WakeTool(operation: "history")`,
`/wake history` in the CLI, and the `wakeStatus` RPC.

## Completion hooks (`on_completion`)

`TaskTool(operation: "start", ..., on_completion: "...")` attaches a
callback to a background task, and `TeamTool` dispatches accept the same
parameter, replacing the poll-status loop:

- If the text is the **name of an existing wake subscription**, that
  subscription is triggered with the task/team event — even if its pattern
  would not match — and nothing else fires. Note the suppression is total:
  while a hook is attached, other matching subscriptions (e.g. an audit
  subscription on `task.*`) are not evaluated for that event.
- Any other text runs as an **inline follow-up prompt** in a fresh session
  seeded with the task output (capped at 2,000 characters) or the team
  outcome, in the task's/team's working directory.
- Inline follow-ups and targeted triggers pass the same guardrails and
  budget as any wake; rejections (rate limit, concurrency cap, missing
  runner) are recorded in the wake history as skips.
- A hook only runs when the task/team actually executes: tasks that are
  aborted stay silent, and team dispatches rejected before execution never
  reach the wake block.

## Webhook trigger (opt-in)

```jsonc
// ~/.kervan/config.json
{
  "wake": {
    "webhook_bind": "127.0.0.1:8199",
  },
}
```

```console
# token comes from the environment only — never from config files
export KERVAN_WAKE_WEBHOOK_TOKEN="$(openssl rand -hex 32)"
```

```console
curl -s -X POST "http://127.0.0.1:8199/wake/pr-review" \
  -H "Authorization: Bearer $KERVAN_WAKE_WEBHOOK_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"action":"opened","number":7}'
```

- `202` — subscription triggered; `404` — unknown subscription; `401` — bad
  token; `403` — listener up but `KERVAN_WAKE_WEBHOOK_TOKEN` not set; `429`
  — rate limited; `409` — skipped by another guardrail.
- The token is read from `KERVAN_WAKE_WEBHOOK_TOKEN` at startup and must be
  presented in the `Authorization: Bearer` header or the
  `X-Kervan-Token` header — query strings are not a token transport. A
  set-but-empty variable counts as unset. Without a token the listener
  rejects every request (fail closed).
- Requests must use `Content-Length` framing — any `Transfer-Encoding`
  header is rejected, and malformed or conflicting headers (invalid field
  names, conflicting `Content-Length` values, duplicate
  `Authorization`/`X-Kervan-Token`) get `400`. The `Bearer` scheme is
  matched case-insensitively.
- Bind to loopback unless a gateway fronts the port.

## Surfaces

- **`WakeTool`** (agent) — `list`, `get`, `add`, `remove`, `toggle`,
  `history`. Mutation operations prompt for permission; read operations are
  free. Headless engines fail closed on the mutations.
- **CLI** — `/wake add "name" "pattern" prompt`, `/wake list`,
  `/wake history`, `/wake toggle <id>`, `/wake remove <id>`.
- **RPC** — `wakeAdd`, `wakeRemove`, `wakeToggle`, `wakeList`, `wakeStatus`,
  plus the `wake_result` notification. The shared gateway command bridge
  exposes `/wake list|history|remove|toggle` for gateway surfaces; the four
  bundled gateways do not register it yet — use the CLI or WakeTool there.

## Configuration

```jsonc
{
  "wake": {
    "enabled": true, // master switch
    "max_turns": 30, // per woken session
    "max_cost_usd": 1.0, // per woken session
    "max_concurrent": 2, // wake sessions running at once
    "default_min_interval_secs": 60, // rate limit when a subscription sets none
    "max_payload_chars": 4000, // event payload chars injected into the prompt
    "history_limit": 50, // status-surface history rows
    "webhook_bind": null, // opt-in, e.g. "127.0.0.1:8199"
  },
}
```

## Feedback loops

Wake sessions run the full tool registry, but their permission posture is
fail-closed: mutating tools (including `TaskTool` and `TeamTool`) prompt,
and unattended sessions cannot answer, so a woken session cannot dispatch
follow-up work unless the operator has explicitly granted those tools. Read
paths still chain — a wake whose session writes an artifact publishes a
further `artifact.created` event. Rate limits and the concurrency cap bound
such chains, and a subscription cannot wake itself within its own
rate-limit window — the history shows any suppressed chain.

## See also

- [Features & Commands](FEATURES.md)
- [Configuration Reference](CONFIGURATION.md)
- [Engine Internals](INTERNALS.md)
- [Multi-Agent Teams](TEAMS.md)
