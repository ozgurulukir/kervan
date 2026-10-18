# Example fixtures

Enable in config: `fixtures.enabled: true` (optional `fixtures.dir` to override the default `~/.baoclaw/_fixture/`). Copy these JSONs there to activate.

## Enforcement semantics

- `toolbelt` IS enforced per-agent via the executor's `allowed_tools` policy. Names must match registry tool names (`mailbox`, `CatalogTool`, `WebSearchTool`, `WebFetchTool`, …); unknown names simply match no tool. An empty `toolbelt` means unrestricted (minus the structural sub-agent exclusions: team/agent-spawn and anti-tamper tools are always filtered).
- `budget.max_tokens` / `budget.max_cost_usd` are enforced per-agent by the query loop (`budget_exceeded` stop), not just recorded. When unset, the team-policy defaults still bound the run ($1 cost / 50 turns per agent).
- `budget.max_hops` bounds fixture→fixture _chains_: a scheduled fire or a fresh trigger event starts its own chain and never trips; only loops (a fixture run's output re-triggering fixtures under the same chain) accumulate visits and trip the breaker. `max_hops` must be ≥ 1.
- Trigger coalescing: a burst of N mailbox deliveries between two ticks runs `mailbox-duty` once, not N times.

## v1 limitations

- Inbox context for `{{mailbox.inbox_summary}}` is empty in v1 (drain-site `notify_mailbox_delivered` wiring deferred), so fixture→fixture chains cannot occur yet — the breaker is tested at the seam (`fire_trigger` with an explicit chain id) for when that lands.
- Engine run state persists to `<fixture_dir>/.state.json`; the registry ignores dotfiles.
- Bootstrap: a fixture with no recorded last run fires on the first tick after enable (a `daily_at` fixture enabled mid-day therefore runs once immediately, quiet hours permitting), then settles into its schedule.
