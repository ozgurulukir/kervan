# Live Data Binding & Action Round-Trip

[Home](../../README.md) > [smartui](./README.md) > **Live Data Binding & Action Round-Trip**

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

Previous: [Cost Rollups and Double Counting](cost-rollups.md) | [Index](./README.md) | Next: [Client-side Export](export.md)
