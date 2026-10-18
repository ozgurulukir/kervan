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

| Type            | Notable fields                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| --------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `card`          | `title`, `tone`, `children`                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `metrics`       | `items[] { value, label, delta, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `table`         | `columns[] { label, width, align }`, `rows[][]` (cells: scalar or `{ text, tone }`)                                                                                                                                                                                                                                                                                                                                                                                                          |
| `status`        | `items[] { label, state: ok/warn/error/info/running, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `alert`         | `title`, `text`, `tone`                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `progress`      | `label`, `value`, `max`, `tone`                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `list`          | `ordered`, `items[] { text, href?, detail }`                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `links`         | `items[] { label, href }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `actions`       | `items[] { label, prompt }` — buttons that send a prompt                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `kv`            | `items[] { k, v }`                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `timeline`      | `items[] { title, when, detail, tone }`                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `heading`       | `text`, `level` (1–6)                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `text`          | `text`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `chart`         | `title`, `labels[]`, `values[]`, `tone` — pure CSS bars                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `form`          | `name`, `action`, `submit`, `fields[] { name, label, type: text/select/checkbox, options?, value?, placeholder? }` — submit shows inline ack feedback (sending → sent / failed; a missing ack times out to an error); acks dispatch through one shared window listener that reaps detached forms (#182), so removed forms release their listeners instead of leaking them                                                                                                                    |
| `activity-feed` | `title?`, `emptyText?` — live fleet feed (5s poll of `events/live.jsonl`, 200 rows), rotation-merged so visible history survives the 1 MiB log rollover (dedupe by ts/kind/correlation id); tone follows the event verdict (`ok:false` = error) and the kind, `mailbox.escalation` warns; per-event node badge + correlation threading for `mailbox.delivered`                                                                                                                               |
| `telemetry`     | `title?`, `emptyText?` — per-run token/cost view over the same feed, rotation-merged like the activity feed (#182) so spend history survives the 1 MiB rollover; renders team rollups (grouped header + per-agent child rows from `agents_detail`), standalone per-agent lines, `dispatch.remote` mesh rows (8-char node badge, burn extras when present), and a separate `fixture.run.end` spend group with its own totals (runs / cost / tokens — never mixed into the agent task rollups) |

`tone` accepts `ok`, `warn`, `error`, `info`, `accent` (case-insensitive).
Unknown component types render as inert placeholders; malformed JSON stays a
plain code block with an error badge.

## Live data binding

A spec can declare data sources:

```json
{
  "data": { "live": { "path": "~/.baoclaw/memory.jsonl" } },
  "children": [
    {
      "type": "metrics",
      "items": [{ "label": "Facts", "value": "{{live.count}}" }]
    }
  ]
}
```

- Paths must resolve inside the gateway's data root (`BAOCLAW_HOME`,
  default `~/.baoclaw`) — traversal and symlink escapes are rejected.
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

## Security

- All dynamic content is set via `textContent` — no HTML injection path.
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
- Browser pages: `/smartui-demo.html` (static component samples) and
  `/smartui-live-test.html?token=…` (hydration + client re-render path).

## See also

- [Features & Commands](FEATURES.md)
- [Usage Guide](USAGE.md)
- [Configuration Reference](CONFIGURATION.md)
