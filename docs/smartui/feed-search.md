# Feed Search

[Home](../../README.md) > [smartui](./README.md) > **Feed Search**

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

Previous: [Client-side Export](export.md) | [Index](./README.md) | Next: [Feed Interactions](feed-interactions.md)
