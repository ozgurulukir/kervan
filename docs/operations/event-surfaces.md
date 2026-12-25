# Event Surfaces & Configuration

[Home](../../README.md) > [operations](./README.md) > **Event Surfaces & Configuration**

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

- [Features & Commands](../features/README.md)
- [Configuration Reference](../configuration/README.md)
- [Engine Internals](../internals/README.md)
- [Multi-Agent Teams](../teams/README.md)

Previous: [Completion Hooks & Webhook Trigger](event-hooks-and-webhooks.md) | [Index](./README.md) | Next: [Security Findings Disposition](security-findings.md)
