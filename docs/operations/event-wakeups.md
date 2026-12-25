# Event-Driven Wake-Ups

[Home](../../README.md) > [operations](./README.md) > **Event-Driven Wake-Ups**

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

Previous: [Windows Asset, Dry Run & Panic Policy](release-platforms.md) | [Index](./README.md) | Next: [Completion Hooks & Webhook Trigger](event-hooks-and-webhooks.md)
