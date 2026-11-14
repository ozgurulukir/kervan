# SmartUI — In-Chat Rich UI (Web Gateway)

Agent replies can embed rich UI by emitting a ` ```smartui ` fenced JSON block.
The web gateway renders the block as components instead of a code fence. The
renderer is vanilla DOM with no build step and no new dependencies; the
daemon is not involved.

## Availability

SmartUI renders only in the web gateway. Other gateways (CLI, TUI, Telegram,
WhatsApp, Feishu) show the block as a plain code fence — the graceful
degradation is intentional, and the JSON remains readable there.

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

| Type            | Notable fields                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `card`          | `title`, `tone`, `children`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `metrics`       | `items[] { value, label, delta, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `table`         | `columns[] { label, width, align }`, `rows[][]` (cells: scalar or `{ text, tone }`), `export?`, `exportFormats?` — with `"export": true` it carries the client-side `CSV` / `MD` affordance, absent it renders exactly as before (see [Client-side export](#client-side-export))                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `status`        | `items[] { label, state: ok/warn/error/info/running, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `alert`         | `title`, `text`, `tone`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `progress`      | `label`, `value`, `max`, `tone`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `list`          | `ordered`, `items[] { text, href?, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `links`         | `items[] { label, href }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `actions`       | `items[] { label, prompt }` — buttons that send a prompt                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `kv`            | `items[] { k, v }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `timeline`      | `items[] { title, when, detail, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `heading`       | `text`, `level` (1–6)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `text`          | `text`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `chart`         | `title`, `labels[]`, `values[]`, `tone` — pure CSS bars                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `form`          | `name`, `action`, `submit`, `fields[] { name, label, type: text/select/checkbox, options?, value?, placeholder? }` — submit shows inline ack feedback (sending → sent / failed; a missing ack times out to an error); acks dispatch through one shared window listener that reaps detached forms (#182), so removed forms release their listeners instead of leaking them                                                                                                                                                                                                                                                                                                                                          |
| `activity-feed` | `title?`, `emptyText?` — live fleet feed (5s poll of `events/live.jsonl`, 200 rows), rotation-merged so visible history survives the 1 MiB log rollover (dedupe by ts/kind/correlation id); tone follows the event verdict (`ok:false` = error) and the kind, `mailbox.escalation` warns; per-event node badge + correlation threading for `mailbox.delivered`                                                                                                                                                                                                                                                                                                                                                     |
| `telemetry`     | `title?`, `emptyText?`, `export?`, `exportFormats?` — per-run token/cost view over the same feed, rotation-merged like the activity feed (#182) so spend history survives the 1 MiB rollover; renders team rollups (grouped header + per-agent child rows from `agents_detail`), standalone per-agent lines, `dispatch.remote` mesh rows (8-char node badge, burn extras when present), and a separate `fixture.run.end` spend group with its own totals (runs / cost / tokens — never mixed into the agent task rollups); with `"export": true` a `CSV` / `MD` export next to the run chip serializes those same drawn rows (rollup headers, their `agents_detail` children, standalone lines, the fixture group) |

`tone` accepts `ok`, `warn`, `error`, `info`, `accent` (case-insensitive).
Unknown component types render as inert placeholders; malformed JSON stays a
plain code block with an error badge.

## Live data binding

A spec can declare data sources:

```json
{
  "data": { "live": { "path": "~/.kervan/memory.jsonl" } },
  "children": [
    {
      "type": "metrics",
      "items": [{ "label": "Facts", "value": "{{live.count}}" }]
    }
  ]
}
```

- Paths must resolve inside the gateway's data root (`KERVAN_HOME`,
  default `~/.kervan`) — traversal and symlink escapes are rejected.
- `.json` parses as JSON, `.jsonl` as a list of per-line JSON objects
  (unparseable lines become `{ "line": "…" }`), anything else as raw text.
- The gateway reads the file, replies with a snapshot, and watches the
  parent directory so updates survive the daemon's atomic
  write-temp-then-rename persistence. Updates push over the existing
  WebSocket and the bound panels re-render automatically (a `● live` badge
  marks hydrated panels). Files larger than 2 MiB are refused — the fleet
  event feed rotates at 1 MiB, under this cap, so `events/live.jsonl` is
  always servable; a `tail` query param (1–1000) returns only the last N
  JSONL rows.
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

## Security

- All dynamic content is set via `textContent` — no HTML injection path.
- The export affordance adds no markup path: the `CSV` / `MD` buttons are
  text-only `button` elements, filenames are built from a fixed panel name
  plus the date, and the downloaded/copied text is the panel model verbatim —
  nothing is inserted into the DOM (`innerHTML` is never used). CSV cells are
  additionally guarded against spreadsheet formula injection (see above).
- Link `href` values must be `http(s)`; other schemes render as inert links
  (`rel="noopener"`, `target="_blank"`).
- File access is whitelist-bound to the data root and size-capped; error
  replies never echo beyond the attempted read failure.
- WebSocket access requires the gateway token and a same-origin upgrade, as
  for every other action.

## Verification

- Hermetic server tests: `cd gateways/web && npm run test` (path whitelist,
  symlink escape, json/jsonl/text parsing, size cap, live update across an
  atomic rename, unwatch).
- Export serializers: `gateways/web/src/smartuiExport.test.ts` (RFC-4180
  quoting, tone flattening, empty rows, formula-injection guard, markdown pipe
  escaping, the `teleRow` → rows mapping, and the Blob/download/revoke path
  under stub globals).
- Browser pages: `/smartui-demo.html` (static component samples) and
  `/smartui-live-test.html?token=…` (hydration + client re-render path).

## See also

- [Features & Commands](FEATURES.md)
- [Usage Guide](USAGE.md)
- [Configuration Reference](CONFIGURATION.md)
