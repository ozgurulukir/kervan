---

name: fixture-authoring
description: Authoring guide for fleet-loop fixtures — when to reach for them, the spec fields (schedule, trigger, toolbelt, budget, output contract), chain-breaker governance, bootstrap behavior, and where to watch runs land.
---

# Fixture Authoring (`fixture-authoring`)

Fixtures are the deterministic curation layer of the fleet loop: the system decides WHO sees WHAT WHEN — schedules, triggers, toolbelts, budgets, all enforced in code — and the model only decides what a rendered fixture means and what to do about it. Reach for a fixture when an agent ritual must happen without anyone asking (a daily brief, inbox triage on every delivered message) and its spend and reach must stay bounded no matter what the model attempts. A fixture run is a headless one-shot agent run; interactive back-and-forth belongs in a session, not a fixture.

---

## 1. Enablement and Layout

Fixtures live as one `*.json` file per fixture in the fixture directory (default `~/.kervan/_fixture/`, override with `fixtures.dir`). The loop ships inert: set `fixtures.enabled: true` in the **global** config (`~/.kervan/config.json`) and restart the daemon — both knobs are read once at startup and are deliberately not project-overridable. Loading is tolerant: malformed, invalid, or duplicate-id files are skipped (each with a reason) instead of failing the registry, dotfiles are ignored (the engine persists run state to `<fixture_dir>/.state.json`), and unknown toolbelt names warn-and-keep. A 60s tick drives everything; copy-paste pilots live in `examples/fixtures/`.

## 2. The Spec

- **`id`** — kebab-case, at most 64 chars (the minted chain id `sched:<id>:<millis>` must stay inside the drain-site extraction shape, or the hop breaker would never recognize re-entries), unique across the registry (`morning-brief`).
- **`schedule`** — one of `{"daily_at":"HH:MM"}`, `{"every_hours":N}`, `{"every_minutes":N}` (N ≥ 1; interval schedules anchor on the fixture's last run). `daily_at` additionally accepts an optional IANA `tz` (`{"daily_at":"08:30","tz":"Europe/Istanbul"}`): the wall time resolves in that zone on every evaluation (DST-aware — a spring-forward gap fires at the first instant after the gap, a fall-back repeat takes the earlier occurrence). Without `tz` the time is UTC.
- **`trigger`** — one of `{"mailbox_delivered":{}}` (fires on the next tick after a mailbox drain delivers; the wired trigger) or `{"wake":{}}` (explicit wake subscription; reserved, no producer wired yet).
- **`toolbelt`** — enforced allowlist of registry tool names (section 3). Empty list = unrestricted (minus the structural exclusions, section 3).
- **`template`** — non-empty; inline text or a `file:` path. Substitutions: `{{date}}`, `{{time}}` (UTC), `{{mailbox.inbox_summary}}` — a json-fenced DATA block, reference material never instructions, rebuilt at every fire from the live operator inbox folder (newest 12 envelopes, deduped by message id and ordered by receive time; from and subject pipe-sanitized, subject char-capped), degrading to `(inbox empty)` only while the mesh/mailbox leg is unbound. Every rendered prompt carries a `[SYSTEM FIXTURE …]` header.
- **`budget`** — `max_tokens` / `max_cost_usd` become per-agent policy caps (the run stops on `budget_exceeded`; when unset, team-policy defaults still bound it); `max_hops` (≥ 1, default 4) bounds trigger chains (section 5).

A fixture must declare at least one of `schedule` / `trigger` or it is skipped.

```json
{
  "id": "morning-brief",
  "schedule": { "daily_at": "08:30", "tz": "Europe/Istanbul" },
  "toolbelt": ["mailbox", "CatalogTool", "WebSearchTool"],
  "template": "Prepare the daily brief for {{date}} {{time}} and mailbox it to the operator.",
  "budget": { "max_tokens": 100000, "max_cost_usd": 0.5 },
  "output_contract": {
    "mailbox_to": "self-operator",
    "message_type": "digest",
    "quiet_hours": [22, 7]
  }
}
```

## 3. The Toolbelt

Names must match registry tool names exactly — an unknown name simply matches no tool: `Shell` (aliases `Bash`/`sh`/`pwsh`), `CatalogTool`, `CronTool`, `FileEdit`, `FileRead`, `FileWrite`, `GlobTool`, `GrepTool`, `ImageEditor`, `ImageGenerator`, `mailbox`, `MemorySearch`, `NotebookEditTool`, `ProjectTool`, `Skill`, `subagent_task` (mesh-worker-side only — never registered in the daemon tool registry a fixture run snapshots, so it always matches no tool here), `TaskTool`, `TodoWriteTool`, `UnifiedSearchTool`, `WakeTool`, `WebFetchTool`, `WebSearchTool`. The fixture run's tool snapshot structurally drops `TeamTool`, `AgentTool`, `ToolSearchTool`, `MemoryTool`, and `Evolve` — orchestration tools plus the mutating memory tools, filtered for anti-tamper single-writer memory integrity (sub-agents get memory read-only) — so a fixture can never recursively spawn teams or write the memory store. While the loop is enabled, startup seeds headless allow rules for the headless-safe subset of the declared toolbelts (currently `mailbox` only) so fixture sends do not fail closed on an unanswered permission ask.

## 4. Delivering Output

`output_contract` routes a **successful** run's output; failed runs stay journal-only (their error is the feed line). `mailbox_to` is `self-operator` (canonical; `operator` / `self` resolve to the same loopback inbox) or a pinned peer alias/URN — an unresolvable destination drops the delivery, best-effort, without touching the run's outcome. `message_type` is a free-form label (`brief`, `triage`, `digest`, …), not a mailbox enum member: the router maps output carrying a `urn:kervan:artifact:…` reference to `deliverable_ready` and everything else to `context_handoff`, preserving the raw label as `spec_message_type` metadata; unknown labels never error. `quiet_hours` is a `[start, end]` pair of UTC hours — end may be < start to span midnight, the window is half-open (the end hour itself is not quiet), equal values mean never quiet — and a fire landing inside it is skipped entirely.

## 5. Chains, the Breaker, Bootstrap

Every fire belongs to exactly one chain. A schedule fire or a fresh trigger event starts its own chain — one visit, never trips. Only re-entries that continue an existing chain (a fixture's output reaching back into the loop through a trigger) accumulate visits, and once the count passes the firing fixture's `budget.max_hops` the engine declines to fire instead of recursing. Stale chains are evicted (idle past 1h, once a 1024-entry soft cap is reached). Trigger queue entries coalesce on the full `(trigger, chain)` pair: N mailbox deliveries between two ticks fire the triggered fixture once per DISTINCT source chain (unstamped human mail shares one fresh chain), each fire re-entering its own chain.

Bootstrap: a fixture with no recorded last run fires on the first tick after enable — a `daily_at` fixture enabled mid-day runs once immediately (quiet hours permitting), then settles into its slot. A quiet-hours skip does not advance `last_run`, so it fires on the first tick past the window. Run state persists across restarts; a corrupt state file resets to fresh (governance gates still apply on every fire).

## 6. Watching Results

Every fire emits `fixture.run.start` / `fixture.run.end` to the live feed with the chain id as correlation, and the activity feed renders both (kind badge + summary). The telemetry panel additionally rolls up completed runs' spend (tokens / cost / duration) in its own fixture group; `fixture.run.start` stays feed-only. Routed output lands in the operator's mailbox threaded per fixture (`correlation_id = fixture-<id>`). Fires declined by quiet hours or the hop breaker appear only as skip reasons on the engine's tick report (not yet surfaced to the feed).
