# Completion Hooks & Webhook Trigger

[Home](../../README.md) > [operations](./README.md) > **Completion Hooks & Webhook Trigger**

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

Previous: [Event-Driven Wake-Ups](event-wakeups.md) | [Index](./README.md) | Next: [Event Surfaces & Configuration](event-surfaces.md)
