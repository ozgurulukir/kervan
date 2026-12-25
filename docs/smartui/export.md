# Client-side Export

[Home](../../README.md) > [smartui](./README.md) > **Client-side Export**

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

Previous: [Live Data Binding & Action Round-Trip](live-binding.md) | [Index](./README.md) | Next: [Feed Search](feed-search.md)
