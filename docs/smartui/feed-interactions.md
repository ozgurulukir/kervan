# Feed Interactions

[Home](../../README.md) > [smartui](./README.md) > **Feed Interactions**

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

Previous: [Feed Search](feed-search.md) | [Index](./README.md) | Next: [Security, SolidJS Port & Verification](security-and-verification.md)
