# SmartUI — In-Chat Rich UI (Web Gateway)

Agent replies can embed rich UI by emitting a ` ```smartui ` fenced JSON block.
The web gateway renders the block as components instead of a code fence. The
renderer is vanilla DOM with no build step and no new dependencies; the
daemon is not involved.

## Availability

SmartUI renders as components **only** in the web gateway. On every other surface
(CLI — interactive, one-shot, and history — Telegram, Feishu, WhatsApp) a
`smartui` fence degrades to a readable plain-text summary — headings, Markdown
tables, `key: value` lines, and bullets — produced by
`ts-ipc/gateway/formatters/smartuiText.ts` (whole message) with its streaming
sibling `smartuiStream.ts` (#889). The language token is matched
the way the web renderer matches it (first whitespace-delimited word of the info
string), and a fence closes at line start, so qualifiers like ` ```smartui status `
or an inline backtick inside the spec degrade as one block. Raw JSON from an
assistant reply is never shown on those surfaces.

Remaining raw paths: an uppercase ` ```SMARTUI ` token — the web renderer is case-sensitive too, so an uppercase fence stays a plain code block everywhere. Thinking previews (Telegram preview and CLI thinking lines) also pass through `replaceSmartuiFences`. Degenerate specs (unknown components, invalid JSON, graphs beyond the element budget) degrade to a single fallback note instead of raw JSON.

## Spec format

The fence body is a JSON spec. Two shapes are accepted:

- **Nested tree** — a node or a bare list of nodes:

  ```json
  {
    "children": [
      { "type": "heading", "text": "Status" },
      { "type": "text", "text": "All systems go" }
    ]
  }
  ```

- **Flat indexed** — `{ "root": "<id>", "elements": { "<id>": node } }`,
  converted to the nested tree automatically. Component types are matched
  case-insensitively (`"Card"` ≡ `"card"`).

A top-level node with a `type` renders itself (its component draws the
children); a bare `{ "children": [...] }` renders each entry.

## Components

| Type            | Notable fields                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `card`          | `title`, `tone`, `children`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `metrics`       | `items[] { value, label, delta, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `table`         | `columns[] { label, width, align }`, `rows[][]` (cells: scalar or `{ text, tone }`), `export?`, `exportFormats?` — with `"export": true` it carries the client-side `CSV` / `MD` affordance, absent it renders exactly as before (see [Client-side export](#client-side-export))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `status`        | `items[] { label, state: ok/warn/error/info/running, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `alert`         | `title`, `text`, `tone?` (yoksa `info`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `progress`      | `label`, `value`, `max`, `tone`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `list`          | `ordered`, `items[] { text, href?, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `links`         | `items[] { label, href }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `actions`       | `items[] { label, prompt }` — buttons that send a prompt                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `kv`            | `items[] { k, v }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `timeline`      | `items[] { title, when, detail, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `heading`       | `text`, `level` (1–6)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `text`          | `text`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `chart`         | `title`, `labels[]`, `values[]`, `tone` — pure CSS bars                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `form`          | `name`, `action`, `title?`, `submit`, `fields[] { name, label, type: text/select/checkbox, options?, value?, placeholder? }` — submit shows inline ack feedback (sending → sent / failed; a missing ack times out to an error); acks dispatch through one shared window listener that reaps detached forms (#182), so removed forms release their listeners instead of leaking them                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `activity-feed` | `title?`, `emptyText?`, `searchable?`, `searchLabel?`, `searchPlaceholder?`, `kindLabel?`, `anyKindLabel?`, `reactions?` — live fleet feed (5s poll of `events/live.jsonl`, 200 rows), rotation-merged so visible history survives the 1 MiB log rollover (dedupe by ts/kind/correlation id); tone follows the event verdict (`ok:false` = error) and the kind, `mailbox.escalation` warns; per-event node badge + correlation threading for `mailbox.delivered`; with `"searchable": true` a client-side filter toolbar (text box + kind dropdown + "errors only" / "warnings only" chips, all ANDed) filters that in-memory window (see [Feed search](#feed-search)); with `"reactions": true` each row grows a thumbs up / down pair whose pressed state is kept in this browser's `localStorage` (see [Feed interactions (tier 1)](#feed-interactions-tier-1))                                                                                                                                                                                                 |
| `telemetry`     | `title?`, `emptyText?`, `export?`, `exportFormats?` — per-run token/cost view over the same feed, rotation-merged like the activity feed (#182) so spend history survives the 1 MiB rollover; renders team rollups (grouped header + per-agent child rows from `agents_detail`), standalone per-agent lines, `dispatch.remote` mesh rows (8-char node badge, burn extras when present), and a separate `fixture.run.end` spend group with its own totals (runs / cost / tokens — never mixed into the agent task rollups); with `"export": true` a `CSV` / `MD` export next to the run chip serializes those same drawn rows (rollup headers, their `agents_detail` children, standalone lines, the fixture group); **no `searchable` filter in this iteration** — #317 shipped the tier-1 filter on `activity-feed` only: telemetry rows are grouped (rollup header + `agents_detail` children + fixture group), so filtering them needs a group-aware predicate, not the per-row one the feed uses; the pure helpers stay row-level and reusable when that lands |

For a team run the same money appears twice — once in the `team-rollup`
line and once per child agent — so aggregating the feed needs a rule:
see [Cost rollups and double counting](#cost-rollups-and-double-counting).

`tone` accepts `ok`, `warn`, `error`, `info`, `accent` (case-insensitive).
Unknown component types render as inert placeholders; malformed JSON stays a
plain code block with an error badge.

## Cost rollups and double counting

One team run reaches the feed more than once, so a naive `sum(cost_usd)` over
every `task.completed` line overstates spend — up to 2x on a team-heavy window.
A spec that aggregates the feed (usually through a `data` binding into
`metrics` / `table` / `chart`) has to pick one source per question.

What the feed carries for a single team execution:

- **One `task.completed` per sub-agent** — `agent: "<id>"` plus `cost_usd`,
  `tokens_in` / `tokens_out`, `turns`, `model`, `ok`, `duration_ms`, emitted
  unconditionally when the agent's turn finishes
  (`kervan-core/src/engine/team/executor.rs`, the `usage_extras_json` call
  site).
- **One rollup `task.completed` per team close** under `agent: "team-rollup"` —
  `rollup: true`, `team_id`, `success`, `agents`, `tokens_total`, `cost_usd`
  (the sum of the child rows), `duration_ms`, and
  `agents_detail[]{agent, status, tokens, cost_usd}`. Built by `rollup_fields`
  (`kervan-core/src/engine/team/budget.rs`) and gated by `teams.telemetry_emit`
  (default `true`), so it is absent — not zero — when that knob is off.
- **Optionally one `fixture.run.end`** for fixture-driven work, repeating the
  same run's `cost_usd`; the renderer keeps that spend in its own group and
  never mixes it into the task rollups.

Example: a team of two agents costing $0.60 and $0.46 writes three
`task.completed` lines — $0.60, $0.46 and a $1.06 rollup. Summing all three
yields $2.12; the real spend is $1.06.

**Pick exactly one aggregation source.**

- Per-agent breakdown → child rows only: `agent != "team-rollup"` (each run
  counted once).
- Per-team breakdown → rollup rows only: `rollup == true`, with
  `agents_detail[]` authoritative for the children.
- Never both. Mixing them is the 2x error above. With `teams.telemetry_emit`
  disabled only the child rows exist; with an old window whose children
  rotated out, only the rollup survives — a consumer that hardcodes one source
  sees zero in the other case.
- Per-model breakdown must use child rows: the rollup carries `tokens_total`,
  no `model`.
- Fixture spend (`fixture.run.end`) stays out of task sums entirely.

**Verification.** Two checks, both cheap:

1. In-payload invariant — every rollup's `cost_usd` equals the sum of its own
   `agents_detail[].cost_usd`. `rollup_fields` derives it that way and
   `rollup_fields_sums_agent_rows` (same file) pins it; a mismatch in a live
   feed means a corrupted or hand-edited line.
2. Cross-source — aggregate a window both ways (children only, then rollups
   only) and compare. Equal totals are the healthy case: a rollup's `cost_usd`
   IS the sum of its children. Unequal totals mean the window cut a team apart
   (a rollup inside `events/live.jsonl` whose children fell into the rotated
   `events/live.1.jsonl`), so merge both files or widen the window:

```bash
python3 - <<'PY'
import json, os
rows = []
for name in ("live.1.jsonl", "live.jsonl"):          # rotation order, oldest first
    path = os.path.expanduser(f"~/.kervan/events/{name}")
    with open(path, encoding="utf-8") as fh:
        rows += [json.loads(l) for l in fh if l.strip()]
tasks = [r for r in rows if r.get("kind") == "task.completed"]
child = sum(r.get("cost_usd", 0) or 0 for r in tasks if r.get("agent") != "team-rollup")
rollup = sum(r.get("cost_usd", 0) or 0 for r in tasks if r.get("agent") == "team-rollup")
naive = sum(r.get("cost_usd", 0) or 0 for r in tasks)
print(f"child rows ${child:.2f} | rollups ${rollup:.2f} | naive sum ${naive:.2f}")
PY
```

A naive sum near `child + rollup` with `child ≈ rollup` is the expected
team-heavy signature, not a bug in the feed.

**What the built-in panels do.** `telemetry` draws a rollup header followed by
one row per `agents_detail` child, and `teleGroup` skips the standalone line
for an agent already shown under its team, so the panel never lists a run
twice; it draws no grand total, and the `CSV` / `MD` export walks that same
grouped model. A custom `metrics` / `table` / `chart` node has no grouping
logic — it renders whatever the binding hands it, so the rule above is the
spec author's job.

`telemetry` also folds fixture runs down to their single representation. The
fixture dispatcher executes each run as a one-agent team (`fixture-<id>`, whose
sole agent id is the run id), so a fixture run reaches the feed three times:
`fixture.run.end`, that agent's `task.completed` line, and the wrapper team's
rollup. `teleRow` keeps the run id parsed out of the `fixture.run.end` reason,
and `teleGroup` drops both task-side copies, so the fixture group is the only
place that spend is drawn and the run chip counts grouped rollups (a wrapper
team is not a task run). New fixture runs no longer write the wrapper rollup at
all — the dispatcher opts the team out with `AgentTeam::without_rollup` — but
rows written before that landed still carry all three, so the fold stays and
covers history. External consumers apply the aggregation rule above either way.

Two boundaries worth knowing. The run id is `<fixture>:<epoch-second>:<seq>`,
where `<seq>` is per-process and not persisted, so a restart inside the same
second can reuse one — harmless for the fold (each run still keeps its own
`fixture.run.end`, so nothing is double-counted or zeroed), but it means the id
is not a durable key. And the fold matches on ids, never on adjacency: a
node-badged line (`dispatch.remote`, a peer's attribution) whose agent happens
to match a run id is left alone, because it is not a copy of the local run.

## Live data binding

A spec can declare data sources:

```json
{
  "data": { "live": { "path": "events/live.jsonl" } },
  "children": [
    {
      "type": "metrics",
      "items": [{ "label": "Events", "value": "{{live.count}}" }]
    }
  ]
}
```

- **Allowlist (#467):** the gateway serves exactly the enumerated UI
  artifacts — `events/live.jsonl` (the fleet event feed) and its one-deep
  rotated sibling `events/live.1.jsonl`. Everything else under the data
  root (`KERVAN_HOME`, default `~/.kervan`) is refused by default: the
  config file, memory, trajectory/session logs, service logs, mailbox
  stores and mesh state are never servable, even inside the root. Roots,
  traversal and symlink escapes are still rejected first. To expose another
  artifact, add its exact root-relative path to `DATA_ALLOWED_FILES` in
  `gateways/web/src/dataChannel.ts` with a test. With no state root at all
  (`env -i`, a unit without `HOME`) the gateway has no containment root, so
  the channel is disabled and every binding request answers
  `No state root: …` — `path.resolve("")` is the gateway's own cwd, and
  serving from there is exactly the fallback #669 deleted. Specs binding other paths
  get a `File is not on the data allowlist` error.
- `.json` parses as JSON, `.jsonl` as a list of per-line JSON objects
  (unparseable lines become `{ "line": "…" }`), anything else as raw text.
- The gateway reads the file, replies with a snapshot, and watches the
  parent directory (one OS watcher per directory, shared by every bound
  file in it) so updates survive the daemon's atomic
  write-temp-then-rename persistence. Updates push over the existing
  WebSocket and the bound panels re-render automatically (a `● live` badge
  marks hydrated panels). Files larger than 2 MiB are refused — the fleet
  event feed rotates at 1 MiB, under this cap, so `events/live.jsonl` is
  always servable; a `tail` query param (1–1000) returns only the last N
  JSONL rows. A connection may watch at most 64 files; requests beyond the
  cap are refused with a `Watch cap reached` error until the client
  unwatches one.
- Bindings reference data two ways: `{{name.sub.path}}` string interpolation
  anywhere in the spec, and `{ "$ref": "name.sub.path" }` for structural
  values (rows, labels, options). An unresolved ref falls back to `$default`
  if given, otherwise `[]` for collection fields and `—` otherwise.
- A third inline form, `{% expr %}`, substitutes a dotted lookup inside
  pre-built strings (e.g. computed summary lines). Values render as plain
  text through `textContent` — no HTML escaping is applied or needed — and
  unresolved refs fall back to `—`, matching `{{ }}`.
- When a rendered message leaves the DOM, the client releases the file
  watcher; watchers are also freed when the socket closes.

## Action round-trip

- `actions` buttons inject their `prompt` into the chat input and send it.
- `form` submit posts a correlated `{action: "form", id, form}` message over
  the WebSocket. The gateway validates the payload, forwards the same
  `[smartui:form] {form, action, values}` chat prompt the agent already
  consumes, and echoes `formAck {id, ok, message}` outcomes back —
  "submitted" on acceptance, then a terminal ack when the agent turn
  completes or fails. The form renders inline feedback (sending → sent /
  failed) matched by id; a missing ack times out into a visible error, and
  malformed submissions are rejected without ever reaching the agent.

## Client-side export

`table` and `telemetry` panels can carry two small buttons — `CSV` and `MD` —
that hand the panel's data to the operator as a file or as a clipboard table.
Everything happens in the browser: the panel's own model is serialized, packed
into a `Blob`, handed to `URL.createObjectURL` and clicked through a synthetic
`<a download>`; no export request ever reaches the gateway and no data leaves
the page. Filenames follow `kervan-<panel>-<YYYY-MM-DD>.<csv|md>`.

**Opt-in.** A panel renders the affordance only when its spec asks for it —
`"export": true` on the `table` or `telemetry` node, optionally narrowed by
`"exportFormats": ["csv"]` (default `["csv", "md"]`; unknown names are dropped
and an unusable value falls back to both). Every spec that does not say
`"export": true` renders exactly what it rendered before the feature existed:
no wrapper markup, no buttons, no listeners.

- `telemetry` rows are the rows the panel draws, in the panel's order: the
  renderer's own grouping (`teleGroup`) decides that a rollup header is
  followed by one row per `agents_detail` child, that same-agent standalone
  duplicate lines are skipped, and that `fixture.run.end` spend forms its own
  group below the task groups. The export walks that same grouped model, so
  per-agent token/cost rows appear in the file and the numbers match the
  screen; it is never a DOM scrape. Columns: Time, Agent, Kind
  (rollup/agent/fixture), Status, Tokens, Cost USD, Duration ms, Turns, Model,
  Node, Summary. Rotation-merged history (the window the panel is showing,
  newest first) is what lands in the file. Money, duration and turn counts stay
  plain dot-decimal numbers so a spreadsheet can sum them; a value the emitter
  never sent is an empty cell, not a fabricated zero — that includes the token
  count (the panel's bar label renders `0` there because a bar needs a number;
  the file leaves the cell empty so a `SUM` cannot be inflated by invented
  zeros).
- `Status` is decided by the renderer's own predicate: an agent or fixture line
  fails on `failed` (`ok: false` / `status: "failed"`), a rollup header fails on
  `success: false`. A row that renders a "failed" badge never exports as `ok`.
- `table` rows are the spec's `columns` / `rows`, tone cells flattened to their
  `.text`. A panel with columns and no rows exports the header alone.
- CSV is RFC-4180: embedded quotes double, fields carrying a quote, comma or
  newline are wrapped, the header row leads, line breaks are LF and decimals
  stay dot-separated. The file starts with a UTF-8 BOM (U+FEFF) so Excel reads
  the non-ASCII labels as UTF-8 instead of the local ANSI page. Cells a
  spreadsheet would evaluate as a formula (`=`, `+`, `-`, `@`, TAB, CR) get a
  leading apostrophe, so a hostile cell cannot run when the file is opened.
- Markdown is a GitHub-flavoured table: `|` is escaped and newlines fold to a
  space, so a cell can never break out of the table; short rows pad to the
  column count. `MD` copies that table to the clipboard
  (`navigator.clipboard.writeText`); when the Clipboard API is unavailable —
  it needs a secure context, so a gateway served over plain http hits this —
  or refuses the write, the same text downloads as `kervan-<panel>-<date>.md`
  instead.
- Exports are never truncated. The panel caps its DOM at 200 rendered rows
  (`TELEMETRY_MAX_ROWS`); the file always carries every row in the view window
  and, when the cap hid rows, ends with a marker row
  (Kind `hidden`, Summary `… N rows hidden (DOM cap)`) so nobody reconciles a
  spreadsheet against a shorter panel by accident.

Pure helpers (also exported on `window.SmartUI` for tests and reuse):

| Helper                          | Contract                                                      |
| ------------------------------- | ------------------------------------------------------------- |
| `toCsv(columns, rows)`          | RFC-4180 text, header row first, tone cells flattened, no BOM |
| `csvText(columns, rows)`        | the CSV file text — BOM + `toCsv` (what the download writes)  |
| `toMarkdown(columns, rows)`     | GFM table, pipes escaped, rows padded to the column count     |
| `exportFormats(node)`           | the opt-in gate: `[]` unless `node.export === true`           |
| `teleExportRow(row)`            | one `teleRow` model row → one export record                   |
| `teleExportRows(evs, cap?)`     | the panel's drawn rows → export rows (+ DOM-cap marker row)   |
| `teleExportColumns`             | the telemetry export column model (Time … Summary)            |
| `copyText(text, fallback?)`     | clipboard write; `fallback()` on a missing/refusing API       |
| `exportFilename(panel, format)` | `kervan-<panel>-<YYYY-MM-DD>.<ext>`                           |
| `downloadText(name, mime, txt)` | Blob → object URL → synthetic `<a download>` click → revoke   |

## Feed search

`activity-feed` can carry a small filter toolbar in its head — **tier 1:
entirely client-side**. Typing, picking a kind or pressing a tone chip filters
the rows the panel already holds (the rotation-merged 200-row window from
`events/live.jsonl`); nothing is refetched, no `?search=` / `?kind=` query
reaches the gateway, and no data leaves the page. Server-side search over the
rotated tail is explicitly out of scope (tier 2, separate issue).

**Opt-in.** A panel renders the toolbar only when its spec asks for it —
`"searchable": true` on the `activity-feed` node. Every spec that does not say
so renders exactly the head it rendered before the feature existed: no
wrapper, no controls, no listener, and the filter stays on its identity path.

```json
{ "type": "activity-feed", "title": "Fleet", "searchable": true }
```

The toolbar is three controls whose predicates are **ANDed** (`feedPass`) —
each one narrows what the previous ones left:

| Control       | Field         | Predicate       | Notes                                                                                                                        |
| ------------- | ------------- | --------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| text box      | `filter.q`    | `feedMatch`     | case-insensitive substring over every field the row renders                                                                  |
| kind dropdown | `filter.kind` | `feedKindMatch` | exact kind, or `prefix.*` family (`fixture.run.*`, `mailbox.*`, `trust.*`)                                                   |
| tone chips    | `filter.tone` | `feedToneMatch` | `errors only` / `warnings only`, decided by the same `feedTone` the row colour uses; click the active chip again to clear it |

- The text match is a case-insensitive substring over the fields a row
  renders: kind, agent / peer alias, node, correlation id, the raw timestamp
  and the joined summary (which carries extras such as `reason`, `fixture`,
  `canonical_path`). The query is trimmed, so padding is not a mismatch, and
  it is compared as a plain string — never compiled as a regex.
- The kind dropdown offers `dispatch.remote`, `fixture.run.*`, `mailbox.*`
  and `trust.*` (the families the issue names) plus "All kinds". A `.*` value
  is a prefix family, anything else an exact kind; it is a shortcut, not a
  whitelist — the text box still reaches every kind. `kindLabel` /
  `anyKindLabel` override the two accessible labels.
- Tone chips map to `error` and `warn`, so an `ok:false` `dispatch.remote`
  lands under "errors only" and a `fixture.run.skip` under "warnings only" —
  the chip and the row dot can never disagree.
- The text box is debounced (~120 ms): a burst of keystrokes costs one
  rebuild; the dropdown and chips rebuild immediately. A rebuild redraws the
  existing merged window in place (the toolbar lives in the panel head, so
  focus is never stolen mid-typing). All three controls are labelled
  (`aria-label` / `aria-pressed`) and keyboard reachable.
- The filter runs over the **whole merged window first**, and the 200-row DOM
  cap applies afterwards: a filter can reach a row the cap would have scrolled
  away while the number of drawn rows stays bounded. Live updates keep the
  filter applied — an incoming row either passes or is simply not drawn.
- Rotation-merge dedupe (`feedKey`) is untouched: it runs on the merge, before
  any filtering, so a filtered-out row is never resurrected or duplicated.
- When a filter hides every row the panel says so instead of claiming the feed
  is empty: `n of m rows hidden by filter` (e.g. `8 of 8 rows hidden by
filter`). Only a filter that hid nothing falls back to the spec's
  `emptyText`. The wake chip and the `kervan:mailbox-delivered` dispatch read
  the unfiltered window, so a filter never makes the panel look idle or
  silences the mailbox refresh.
- The rebuild signature carries the normalised filter **and the hidden
  count**: without the filter a keystroke changed nothing the gate could see
  and typing rebuilt nothing; without the hidden count a filter that hides
  _everything_ pinned the visible set at 0 rows / no newest ts, so a growing
  window never changed the signature and the "n rows hidden" line went stale.

Pure helpers (also exported on `window.SmartUI` for tests and reuse):

| Helper                     | Contract                                                             |
| -------------------------- | -------------------------------------------------------------------- |
| `feedMatch(ev, q)`         | case-insensitive substring over the fields a row renders             |
| `feedKindMatch(ev, kind)`  | exact kind, or `prefix.*` family; empty selector = no constraint     |
| `feedToneMatch(ev, tone)`  | `error` / `warn` per `feedTone`; empty selector = no constraint      |
| `feedFilterState(f)`       | normalise a query string **or** `{ q, kind, tone }`                  |
| `feedFilterActive(f)`      | does the filter constrain any axis? (identity path when it does not) |
| `feedPass(ev, f)`          | text AND kind AND tone                                               |
| `feedFilter(rows, f)`      | rows passing `f`; unconstrained filter returns `rows` unchanged      |
| `feedView(rows, f)`        | what the timeline draws: filter → drop junk → cap → newest first     |
| `feedEmptyText(v, h, t)`   | empty-state line: `n of m rows hidden by filter`, else `t`           |
| `feedSig(view, f, hidden)` | rebuild signature: filter + visible count + newest ts + hidden       |

## Feed interactions (tier 1)

`activity-feed` rows can carry a **reaction** — the operator's own triage mark
("this was useful", "this row is noise"). It is **tier 1: entirely local**,
with zero server surface.

**Opt-in.** A panel grows the affordance only when its spec asks for it —
`"reactions": true` on the `activity-feed` node. Every spec that does not say
so renders exactly the rows it rendered before: no bar, no listener, no
storage read.

```json
{ "type": "activity-feed", "title": "Fleet", "reactions": true }
```

- **Fixed allowlist, no free-typed glyphs.** The set is thumbs up / thumbs
  down (`up` / `down`). The glyph and the accessible label come from that
  table — never from the event, never from storage — so a value written into
  `localStorage` by hand (or by another script on the origin) can never reach
  the DOM. Stored values outside the allowlist are dropped on read.
- **Identity-based key.** A reaction is stored under the event identity the
  rotation merge already dedupes on — `ts` + `kind` + `correlation_id`
  (`reactionKey`, a named wrapper over `feedKey`). Same record read from the
  new file generation carries the same key, so react → rotate → react the
  same row is **one** stored value, not two.
- **One row, at most one reaction.** Clicking a thumb stores it; clicking the
  same thumb again clears it; clicking the other replaces it.
- **Accessible, and no markup path.** Each thumb is a `button` with
  `aria-pressed` and an `aria-label` set as attributes, the glyph set through
  `textContent`; `innerHTML` is never used. A stored reaction stays visible
  when the row is not hovered — "I already looked at this" is the point.
- **Tone stays authoritative.** A reaction never changes the row tone:
  `ok:false` stays red whatever the thumbs say. Reactions record operator
  attention; they are not a verdict and not a governance signal.

### Persistence tiers

| Tier                            | Where the state lives                                           | Status                                                                                                                                  |
| ------------------------------- | --------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| **T1 — `localStorage`**         | `kervan.smartui.feed.reactions.v1`, this browser, this origin   | **shipped here**; zero server surface                                                                                                   |
| **T2 — gateway reaction store** | gateway appends `events/reactions.jsonl` via a WebSocket action | follow-up; a **new write surface**, so it needs a SECURITY + trust note first (who may write, what is authenticated, how it is bounded) |
| **T3 — daemon form channel**    | a reaction rides `[smartui:form]`                               | **rejected for v1**: it would burn a full agent turn per click                                                                          |

What tier 1 is, honestly: `localStorage` is **per-browser, per-origin,
unauthenticated, and unbounded-untrusted** — any script on the origin can read
and rewrite it, there is no identity attached, nothing is size-bounded beyond
the browser quota, and it does not survive a different browser or device. So it
is **UI state only**: it must never be read as a signal by the gateway, the
daemon, or a governance decision. Tier 2 is the answer the day reactions become
shared or acted on — and the three injected helpers below are shaped so a
gateway-backed store can slot in behind them without touching the render path.

### How the state survives a rebuild

The timeline rebuild is gated on `feedSig` (visible set + filter + hidden
count), so the panel sometimes redraws and sometimes deliberately does not. The
reaction state is **never** row-local:

- the bar built for each drawn row is painted from the store
  (`paintReactionBar` → `reactionState`), so a **rebuild** (fresh nodes) draws
  the same pressed state the last one had;
- a click goes `toggleReaction` → `saveReactions` → `repaintReactions`
  (in place), so a **skipped** render still shows the new state — the sig does
  not need to know about reactions;
- the browser's `storage` event (fired only in the _other_ tabs of the origin)
  re-reads the store and repaints, so tabs converge last-write-wins;
- a refused store (quota, private mode, no `localStorage`) degrades to an
  in-memory map for the page view — a reaction never throws into the render
  path, and a corrupt document reads as `{}` instead of breaking the feed.

Pure helpers, storage-injected, also exported on `window.SmartUI`:

| Helper                          | Contract                                                         |
| ------------------------------- | ---------------------------------------------------------------- |
| `reactionKey(ev)`               | the event's storage key (`ts` / `kind` / `correlation_id`)       |
| `reactionValue(v)`              | `v` when allowlisted, `""` otherwise                             |
| `loadReactions(storage, ns)`    | read the map; absent / corrupt / junk / throwing store → `{}`    |
| `toggleReaction(map, key, v)`   | same value clears, opposite replaces, returns a **new** map      |
| `saveReactions(storage, ns, m)` | write the allowlist-filtered map; `false` when the store refuses |
| `reactionState(map, key)`       | the allowlist + pressed flags — a bar's whole draw model         |

## Security

- All dynamic content is set via `textContent` — no HTML injection path.
- The feed filter adds no markup path either: the query is never
  interpolated into HTML or `innerHTML` (it is compared as a plain string and
  never echoed into the DOM — the kind options, chip labels and the "n of m
  rows hidden by filter" line are fixed text set through `textContent`), and
  it never leaves the page.
- The export affordance adds no markup path: the `CSV` / `MD` buttons are
  text-only `button` elements, filenames are built from a fixed panel name
  plus the date, and the downloaded/copied text is the panel model verbatim —
  nothing is inserted into the DOM (`innerHTML` is never used). CSV cells are
  additionally guarded against spreadsheet formula injection (see above).
- Reactions add no markup path either: the thumbs are text-only `button`
  elements whose glyph and label come from a fixed allowlist, `aria-pressed` /
  `aria-label` are set as attributes (`textContent` for the glyph), and nothing
  read out of `localStorage` is ever interpolated into the DOM — a stored value
  outside the allowlist is dropped on read, so a hostile document degrades to
  "unpressed". Remember what the store is: per-browser, per-origin,
  unauthenticated, unbounded-untrusted, therefore UI state only — never a
  governance signal (tier 2 needs its own trust note).
- Link `href` values must be `http(s)`; other schemes render as inert links
  (`rel="noopener"`, `target="_blank"`).
- File access is whitelist-bound to the data root and size-capped; error
  replies never echo beyond the attempted read failure.
- WebSocket access requires the gateway token and a same-origin upgrade, as
  for every other action.

## SolidJS port (`ui/src/smartui`, #1238)

The renderer is being migrated into typed SolidJS modules under
`ui/src/smartui/` (cutover to it is #1239; until then the gateway keeps
serving `gateways/web/public/smartui.js`). The port preserves the
spec normalization (nested tree + flat `{root, elements}`), the
`http(s)`-only href guard, the defensive tone fallbacks, Level-2 form
round-trips, and the pure CSV/Markdown serializers (formula-injection
guard + UTF-8 BOM). Differences from the vanilla page are deliberate
and small: live bindings and forms talk only to the shared `Transport`
seam (no `window` events), unmounting a live-bound panel sends
`unwatch` from SolidJS `onCleanup` instead of waiting for the next
pushed update, and a `{$ref}` with a sibling `$default` now resolves
(the vanilla single-key check made that fallback unreachable). Action
buttons call a host-injected prompt callback rather than dispatching a
window event, since the composer seam differs per surface.

## Verification

- SolidJS port: `cd ui && npx vitest run src/smartui` (CSV/Markdown
  serializers, spec normalization, substitution, feed filter/reactions,
  telemetry grouping/export, form ack folding, the Transport live
  store incl. retry/timeout and `unwatch` on dispose, plus a source
  guard: zero raw-HTML sinks, every href through `safeHref`).
- Hermetic server tests: `cd gateways/web && npm run test` (path whitelist,
  symlink escape, json/jsonl/text parsing, size cap, live update across an
  atomic rename, unwatch).
- Export serializers: `gateways/web/src/smartuiExport.test.ts` (RFC-4180
  quoting, tone flattening, empty rows, formula-injection guard, markdown pipe
  escaping, the `teleRow` → rows mapping, and the Blob/download/revoke path
  under stub globals).
- Feed filter: `gateways/web/src/smartuiFeed.test.ts` (`feedFilter` identity on
  an unconstrained filter, text matching across kind / agent / alias / node /
  correlation id / ts / summary, case- and whitespace-insensitivity, no match →
  empty, filter-before-cap over a 300-row window, `feedKindMatch` exact vs
  `prefix.*` families, `feedToneMatch` agreeing with `feedTone`, the text AND
  kind AND tone composition, the toolbar's option tables, `feedEmptyText`'s
  `n of m rows hidden by filter` copy, the hidden counter staying truthful as
  the window grows under a filter that hides everything, and the `feedSig`
  changes that make a keystroke — or a new hidden row — actually rebuild).
- Feed reactions: `gateways/web/src/smartuiReactions.test.ts` (the pinned
  namespace + allowlist, `reactionKey` stability across a rotation re-read,
  corrupt / absent / junk / throwing stores all reading as `{}`, allowlist
  filtering on read and on write, same-value clear / opposite replace / new-map
  semantics, the `save → load` round-trip, tone independence on an `ok:false`
  row, and the render-level survival: a rebuild from the store, an in-place
  repaint after a click, and a persistence round-trip — plus a source guard
  that the bar is built from the store and never with `innerHTML`).
- Fixture folding: `gateways/web/src/smartuiTelemetry.test.ts` — `teleRow`
  exposing the fixture run id; a wrapper team's rollup plus its agent line
  collapsing into the fixture group only; the same fold when
  `teams.telemetry_emit` left no rollup; an unrelated older in-flight line
  surviving beside a fixture wrapper; the fold working across interleaved
  foreign lines (ids, not adjacency); a rollup with `agents_detail: []` or none
  at all never being mistaken for a wrapper; a node-badged row surviving; and
  `teleRunCount` counting grouped rollup headers only — plus
  `gateways/web/src/smartuiExport.test.ts` ("one fixture run, one export row")
  proving the export re-groups through the same `teleGroup` path.
- Browser pages: `/smartui-demo.html` (static component samples, including a
  `"searchable": true` / `"reactions": true` `activity-feed` over a static
  sample feed answered by a demo-side data transport, so the toolbar, the
  reactions and the hidden-counter empty state are demoable without a gateway)
  and `/smartui-live-test.html?token=…` (hydration + client re-render path).

## See also

- Agent-facing summary of this page: `.kervan/skills/smartui/SKILL.md`
- [Features & Commands](FEATURES.md)
- [Usage Guide](USAGE.md)
- [Configuration Reference](CONFIGURATION.md)
