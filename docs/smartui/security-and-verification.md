# Security, SolidJS Port & Verification

[Home](../../README.md) > [smartui](./README.md) > **Security, SolidJS Port & Verification**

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

The renderer lives in typed SolidJS modules under
`ui/src/smartui/` (the #1239 cutover made it the served renderer; the
vanilla bundle is retired). The port preserves the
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
window event, since the composer seam differs per surface. Inline SmartUI
cards inside chat assistant messages are parsed by
`ui/src/chat/smartuiSegments.ts` and rendered directly inside
`ui/src/chat/components/MarkdownBody.tsx` (wired in `ui/src/App.tsx`).

## Verification

- SolidJS port: `cd ui && npx vitest run src/smartui src/chat/smartuiSegments.test.ts` —
  covers CSV/Markdown serializers and export (`csv.test.ts`, `markdown.test.ts`,
  `download.test.ts`, `exportGate.test.ts`), spec normalization and substitution
  (`normalize.test.ts`, `subst.test.ts`), tones (`tones.test.ts`), components
  (`components.test.ts`), feed filter and reactions (`feed.test.ts`,
  `feedFilter.test.ts`, `reactions.test.ts`), telemetry grouping/export
  (`telemetry.test.ts`), form ack folding (`form.test.ts`), the Transport live
  store incl. retry/timeout and `unwatch` on dispose (`live.test.ts`), source
  guards (`security.test.ts`: zero raw-HTML sinks, every href through
  `safeHref`), and inline chat segment parsing (`smartuiSegments.test.ts`).
- Rust gateway tests: `cargo test -p kervan-web` (path whitelist, symlink
  escape, json/jsonl/text parsing, size cap, live update across an atomic
  rename, unwatch).
- Browser pages: `/smartui-demo.html` (static component samples, including a
  `"searchable": true` / `"reactions": true` `activity-feed` over a static
  sample feed answered by a demo-side data transport, so the toolbar, the
  reactions and the hidden-counter empty state are demoable without a gateway)
  and `/smartui-live-test.html?token=…` (hydration + client re-render path).

## See also

- Agent-facing summary of this page: `.kervan/skills/smartui/SKILL.md`
- [Features & Commands](../features/README.md)
- [Usage Guide](../usage/README.md)
- [Configuration Reference](../configuration/README.md)

Previous: [Feed Interactions](feed-interactions.md) | [Index](./README.md) | Next: [Kervan Operations Runbook](../operations/runbook-startup.md)
