# Example fixtures

Enable in config: `fixtures.enabled: true` (optional `fixtures.dir` to override the default `~/.baoclaw/_fixture/`). Copy these JSONs there to activate.

## v1 limitations

- `toolbelt` is recorded and emitted but NOT enforced (SubAgent has no per-agent allowed_tools yet).
- Inbox context for `{{mailbox.inbox_summary}}` is empty in v1 (drain-site `notify_mailbox_delivered` wiring deferred).
- `budget.max_tokens`/`max_cost_usd` map to native TeamBudget caps; `max_hops` is loop-side.
