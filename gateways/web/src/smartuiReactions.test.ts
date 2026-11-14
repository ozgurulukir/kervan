// SmartUI feed row reactions (#318). Statically imports the browser IIFE
// public/smartui.js (see smartuiTestSetup.ts for the stub ordering) and pins
// the tier-1 contract:
//   • the storage helpers take the store as an ARGUMENT (`loadReactions /
//     toggleReaction / saveReactions`), so the whole contract is testable
//     with a fake localStorage — no jsdom, no browser, no shared state.
//   • an absent key, corrupt JSON, a non-object body or a THROWING store all
//     degrade to `{}` (a broken store must never break the feed), and every
//     value is filtered through the allowlist on the way in and out.
//   • toggleReaction returns a NEW map: the same value clears, the opposite
//     replaces, an unknown value stores nothing.
//   • the storage key is the rotation-merge identity (ts / kind /
//     correlation_id), so react → rotate → react the same row stays ONE
//     stored value.
//   • render level: bars are built from the store, so a rebuild (fresh DOM
//     nodes, exactly what the panel's sig does when it changes) and a repaint
//     (same nodes, what a click does) draw the same pressed state — including
//     after a persistence round-trip, which is what survives a page reload.
// The final test is a source guard: the row loop must build the bar from the
// store, the rebuild branch must drop the stale bar list, and the reaction
// code must never build markup with innerHTML.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");
const NS = "kervan.smartui.feed.reactions.v1";

interface ReactionState {
  value: string;
  glyph: string;
  label: string;
  pressed: boolean;
}

interface ReactionApi {
  reactionNamespace: string;
  reactionSet: { value: string; glyph: string; label: string }[];
  reactionKey: (ev: unknown) => string;
  reactionValue: (v: unknown) => string;
  loadReactions: (storage: unknown, ns?: string) => Record<string, string>;
  toggleReaction: (
    map: unknown,
    key: string,
    next: unknown,
  ) => Record<string, string>;
  saveReactions: (storage: unknown, ns: string, map: unknown) => boolean;
  reactionState: (map: unknown, key: unknown) => ReactionState[];
  reactionBar: (
    ev: unknown,
    map: unknown,
    onToggle?: (key: string, value: string) => void,
  ) => FakeEl;
  paintReactionBar: (
    bar: FakeEl | null,
    map: unknown,
    key: unknown,
  ) => ReactionState[] | null;
  feedTone: (ev: unknown) => string;
}

function loadSmartUi(): ReactionApi {
  const api = stubWindow.SmartUI as ReactionApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

// ── fake localStorage ──────────────────────────────────────────
// The helpers are injected with the store, so this is the whole browser.
interface FakeStorage {
  getItem: (k: string) => string | null;
  setItem: (k: string, v: string) => void;
  removeItem: (k: string) => void;
  dump: () => Record<string, string>;
  data: Map<string, string>;
}

function fakeStorage(seed: Record<string, string> = {}): FakeStorage {
  const data = new Map(Object.entries(seed));
  return {
    data,
    getItem: (k) => (data.has(k) ? String(data.get(k)) : null),
    setItem: (k, v) => {
      data.set(k, String(v));
    },
    removeItem: (k) => {
      data.delete(k);
    },
    dump: () => Object.fromEntries(data),
  };
}

/** A localStorage that is present but refuses to work (quota / private mode
 *  / a hostile shim): both directions throw. */
const hostileStorage = {
  getItem: () => {
    throw new Error("SecurityError");
  },
  setItem: () => {
    throw new Error("QuotaExceededError");
  },
};

// ── fake DOM ───────────────────────────────────────────────────
// Just enough for el() + reactionBar/paintReactionBar: createElement,
// children, textContent/className, setAttribute, addEventListener, click.
interface FakeEl {
  tagName: string;
  className: string;
  textContent: string;
  title: string;
  type: string;
  attributes: Record<string, string>;
  children: FakeEl[];
  listeners: Record<string, ((ev?: unknown) => void)[]>;
  appendChild: (c: FakeEl) => FakeEl;
  setAttribute: (k: string, v: unknown) => void;
  getAttribute: (k: string) => string | undefined;
  addEventListener: (t: string, fn: (ev?: unknown) => void) => void;
  click: () => void;
}

function fakeEl(tagName: string): FakeEl {
  const n: FakeEl = {
    tagName,
    className: "",
    textContent: "",
    title: "",
    type: "",
    attributes: {},
    children: [],
    listeners: {},
    appendChild(c: FakeEl) {
      n.children.push(c);
      return c;
    },
    setAttribute(k: string, v: unknown) {
      n.attributes[k] = String(v);
    },
    getAttribute(k: string) {
      return n.attributes[k];
    },
    addEventListener(t: string, fn: (ev?: unknown) => void) {
      (n.listeners[t] = n.listeners[t] || []).push(fn);
    },
    click() {
      (n.listeners["click"] || []).forEach((fn) => fn());
    },
  };
  return n;
}

/** Run `fn` with `document` swapped for the fake DOM (smartui.js resolves
 *  the bare identifier against globalThis at call time). */
function withFakeDom<T>(fn: () => T): T {
  const globals = globalThis as unknown as { document?: unknown };
  const real = globals.document;
  globals.document = {
    createElement: (tag: string) => fakeEl(tag),
    createTextNode: (t: unknown) => {
      const n = fakeEl("#text");
      n.textContent = String(t == null ? "" : t);
      return n;
    },
  };
  try {
    return fn();
  } finally {
    globals.document = real;
  }
}

const ev = (kind: string, extra: object = {}) => ({
  ts: "2026-10-16T00:00:00Z",
  kind,
  ...extra,
});

/** The panel's rebuild path, minus the feed plumbing: one bar per row, built
 *  from the store (never from row-local state). */
function drawRows(
  ui: ReactionApi,
  evs: object[],
  map: Record<string, string>,
  onToggle?: (key: string, value: string) => void,
): FakeEl[] {
  return withFakeDom(() => evs.map((e) => ui.reactionBar(e, map, onToggle)));
}

function pressedOf(bar: FakeEl): Record<string, string> {
  const out: Record<string, string> = {};
  for (const btn of bar.children)
    out[btn.textContent] = btn.attributes["aria-pressed"] ?? "";
  return out;
}

// ── namespace + allowlist ──────────────────────────────────────
test("reaction namespace and allowlist are the pinned tier-1 values", () => {
  const ui = loadSmartUi();
  assert.equal(ui.reactionNamespace, NS);
  // Thumbs only: no free-typed glyphs, so nothing outside the table can be
  // drawn (the glyph and the label come from here, never from storage).
  assert.deepEqual(
    ui.reactionSet.map((r) => r.value),
    ["up", "down"],
  );
  for (const r of ui.reactionSet) {
    assert.ok(r.glyph.length > 0 && r.label.length > 0);
  }
});

test("reactionKey is the rotation-merge identity, so a rotated row keeps one key", () => {
  const ui = loadSmartUi();
  const row = ev("fixture.run.skip", { correlation_id: "corr-1" });
  const key = ui.reactionKey(row);
  // Same record read from the new file generation → identical key…
  const reRead = { ...row };
  assert.equal(ui.reactionKey(reRead), key);
  // …while a different record (ts, kind or correlation id) differs.
  assert.notEqual(ui.reactionKey({ ...row, correlation_id: "corr-2" }), key);
  assert.notEqual(ui.reactionKey({ ...row, kind: "dispatch.remote" }), key);
  assert.notEqual(ui.reactionKey({ ...row, ts: "2026-10-16T00:00:01Z" }), key);
  // Framing-less rows fall back to content identity; non-objects have none.
  assert.equal(
    ui.reactionKey({ line: "not json" }),
    JSON.stringify({ line: "not json" }),
  );
  assert.equal(ui.reactionKey(null), "");
  assert.equal(ui.reactionKey("nope"), "");
});

test("reactionValue keeps only allowlisted values", () => {
  const ui = loadSmartUi();
  assert.equal(ui.reactionValue("up"), "up");
  assert.equal(ui.reactionValue("down"), "down");
  assert.equal(ui.reactionValue("👀"), "");
  assert.equal(ui.reactionValue("UP"), "");
  assert.equal(ui.reactionValue(undefined), "");
  assert.equal(ui.reactionValue({ up: true }), "");
});

// ── load ───────────────────────────────────────────────────────
test("loadReactions tolerates an absent key, corrupt JSON and junk bodies", () => {
  const ui = loadSmartUi();
  assert.deepEqual(ui.loadReactions(fakeStorage(), NS), {});
  assert.deepEqual(
    ui.loadReactions(fakeStorage({ [NS]: "" }), NS),
    {},
    "an empty string is not JSON",
  );
  assert.deepEqual(
    ui.loadReactions(fakeStorage({ [NS]: "{not json" }), NS),
    {},
    "corrupt JSON degrades to an empty map, never a throw",
  );
  // Valid JSON that is not an object map is useless — and an array is not a
  // map either (Object.keys would otherwise "work").
  for (const body of ["null", "42", '"up"', "[1,2]", "true"]) {
    assert.deepEqual(ui.loadReactions(fakeStorage({ [NS]: body }), NS), {});
  }
});

test("loadReactions drops values outside the allowlist", () => {
  const ui = loadSmartUi();
  const stored = JSON.stringify({
    "k-1": "up",
    "k-2": "👀",
    "k-3": "yes",
    "k-4": 7,
    "k-5": "down",
    "": "up",
  });
  // Nothing typed into storage by hand can reach the DOM.
  assert.deepEqual(ui.loadReactions(fakeStorage({ [NS]: stored }), NS), {
    "k-1": "up",
    "k-5": "down",
  });
});

test("loadReactions survives a missing or throwing store, and reads its own namespace", () => {
  const ui = loadSmartUi();
  assert.deepEqual(ui.loadReactions(null, NS), {});
  assert.deepEqual(ui.loadReactions({}, NS), {});
  assert.deepEqual(ui.loadReactions(hostileStorage, NS), {});
  // The namespace is an argument, so a second store (or a future tier-2
  // adapter) cannot collide with the feed's map.
  const store = fakeStorage({
    [NS]: JSON.stringify({ a: "up" }),
    "other.ns": JSON.stringify({ b: "down" }),
  });
  assert.deepEqual(ui.loadReactions(store, NS), { a: "up" });
  assert.deepEqual(ui.loadReactions(store, "other.ns"), { b: "down" });
});

// ── toggle ─────────────────────────────────────────────────────
test("toggleReaction clears on the same value and replaces on the opposite", () => {
  const ui = loadSmartUi();
  const key = "row-1";
  // React…
  const first = ui.toggleReaction({}, key, "up");
  assert.deepEqual(first, { [key]: "up" });
  // …the SAME value clears (a second click un-reacts)…
  const cleared = ui.toggleReaction(first, key, "up");
  assert.deepEqual(cleared, {});
  // …and the opposite replaces, one reaction per row.
  assert.deepEqual(ui.toggleReaction(first, key, "down"), { [key]: "down" });
  assert.deepEqual(ui.toggleReaction({ [key]: "down" }, key, "up"), {
    [key]: "up",
  });
});

test("toggleReaction returns a NEW map and never mutates its argument", () => {
  const ui = loadSmartUi();
  const before = { a: "up" };
  const snapshot = JSON.stringify(before);
  const after = ui.toggleReaction(before, "b", "down");
  assert.notEqual(after, before, "a new map, not a mutation");
  assert.deepEqual(before, JSON.parse(snapshot), "the input is untouched");
  assert.deepEqual(after, { a: "up", b: "down" });
  // Unknown values and unknown/none keys store nothing (but still copy).
  assert.deepEqual(ui.toggleReaction(after, "c", "👀"), after);
  assert.deepEqual(ui.toggleReaction(after, "", "up"), after);
  // Junk input degrades to an empty map rather than throwing.
  assert.deepEqual(ui.toggleReaction(null, "k", "up"), { k: "up" });
  assert.deepEqual(ui.toggleReaction("nope", "k", "up"), { k: "up" });
});

// ── save ───────────────────────────────────────────────────────
test("saveReactions round-trips through loadReactions", () => {
  const ui = loadSmartUi();
  const store = fakeStorage();
  const map = { "row-1": "up", "row-2": "down" };
  assert.equal(ui.saveReactions(store, NS, map), true);
  // One JSON document under the pinned namespace key…
  assert.deepEqual(Object.keys(store.dump()), [NS]);
  assert.deepEqual(JSON.parse(store.dump()[NS]), map);
  // …and the read path returns exactly what was written.
  assert.deepEqual(ui.loadReactions(store, NS), map);
  // Clearing a row rewrites the document (no tombstone left behind).
  const cleared = ui.toggleReaction(map, "row-1", "up");
  assert.equal(ui.saveReactions(store, NS, cleared), true);
  assert.deepEqual(ui.loadReactions(store, NS), { "row-2": "down" });
});

test("saveReactions filters the allowlist and reports a refusing store", () => {
  const ui = loadSmartUi();
  const store = fakeStorage();
  assert.equal(
    ui.saveReactions(store, NS, { keep: "up", drop: "👀", junk: 42 }),
    true,
  );
  assert.deepEqual(JSON.parse(store.dump()[NS]), { keep: "up" });
  // No store / a throwing store → false, and the caller keeps its in-memory
  // map: a reaction must never throw into the render path.
  assert.equal(ui.saveReactions(null, NS, { a: "up" }), false);
  assert.equal(ui.saveReactions({}, NS, { a: "up" }), false);
  assert.equal(ui.saveReactions(hostileStorage, NS, { a: "up" }), false);
});

// ── render level: state survives a re-render ───────────────────
test("a rebuilt row draws the stored reaction (fresh DOM, same store)", () => {
  const ui = loadSmartUi();
  const rows = [ev("fixture.run.skip", { correlation_id: "corr-1" })];
  const key = ui.reactionKey(rows[0]);
  // Nothing stored yet: both thumbs unpressed on a fresh draw.
  const before = drawRows(ui, rows, {});
  assert.deepEqual(pressedOf(before[0]), { "👍": "false", "👎": "false" });
  // Store a reaction, run the rebuild again (brand-new nodes — what the
  // panel's sig gate does when the visible set changes).
  const store = ui.toggleReaction({}, key, "up");
  const after = drawRows(ui, rows, store);
  assert.notEqual(after[0], before[0], "a rebuild really is a new node");
  assert.deepEqual(pressedOf(after[0]), { "👍": "true", "👎": "false" });
  assert.match(after[0].children[0].className, /\bsui-react-on\b/);
  assert.equal(
    after[0].children[0].attributes["aria-label"],
    "Mark useful",
    "labels come from the allowlist, via attributes",
  );
});

test("a click updates the store and repaints the drawn bar in place", () => {
  const ui = loadSmartUi();
  const rows = [ev("dispatch.remote", { correlation_id: "corr-9" })];
  let store: Record<string, string> = {};
  const bars = drawRows(ui, rows, store, (key, value) => {
    store = ui.toggleReaction(store, key, value);
    // What the panel's onReact does after persisting: repaint what is drawn.
    for (const bar of bars) ui.paintReactionBar(bar, store, key);
  });
  const key = ui.reactionKey(rows[0]);
  // The sig is unchanged by a click, so render() skips — the bar itself must
  // carry the new state. Press "down"…
  bars[0].children[1].click();
  assert.deepEqual(store, { [key]: "down" });
  assert.deepEqual(pressedOf(bars[0]), { "👍": "false", "👎": "true" });
  // …then "up": opposite replaces, still one stored value.
  bars[0].children[0].click();
  assert.deepEqual(store, { [key]: "up" });
  assert.deepEqual(pressedOf(bars[0]), { "👍": "true", "👎": "false" });
  // …and the same thumb again clears it.
  bars[0].children[0].click();
  assert.deepEqual(store, {});
  assert.deepEqual(pressedOf(bars[0]), { "👍": "false", "👎": "false" });
});

test("reaction state survives a persistence round-trip (page reload)", () => {
  const ui = loadSmartUi();
  const storage = fakeStorage();
  const rows = [
    ev("fixture.run.skip", { correlation_id: "corr-1" }),
    ev("dispatch.remote", { correlation_id: "corr-2" }),
  ];
  const key0 = ui.reactionKey(rows[0]);
  // Click on the FIRST bar only.
  const first = drawRows(ui, rows, ui.loadReactions(storage, NS), (key, v) => {
    ui.saveReactions(
      storage,
      NS,
      ui.toggleReaction(ui.loadReactions(storage, NS), key, v),
    );
  });
  first[0].children[0].click();
  // A reload reads the store back from storage and rebuilds every row.
  const reloaded = ui.loadReactions(storage, NS);
  assert.deepEqual(reloaded, { [key0]: "up" });
  const redrawn = drawRows(ui, rows, reloaded);
  assert.deepEqual(pressedOf(redrawn[0]), { "👍": "true", "👎": "false" });
  assert.deepEqual(
    pressedOf(redrawn[1]),
    { "👍": "false", "👎": "false" },
    "a reaction belongs to its own row",
  );
});

test("reactions never touch the row tone (ok:false stays red)", () => {
  const ui = loadSmartUi();
  const failed = ev("dispatch.remote", { ok: false, correlation_id: "corr-1" });
  const key = ui.reactionKey(failed);
  const store = ui.toggleReaction({}, key, "up");
  assert.deepEqual(ui.reactionState(store, key)[0].pressed, true);
  // The verdict is authoritative whatever the operator thumbs.
  assert.equal(ui.feedTone(failed), "error");
  // And an unknown key draws nothing pressed (no accidental cross-row state).
  assert.deepEqual(
    ui.reactionState(store, "some-other-row").map((s) => s.pressed),
    [false, false],
  );
  // A junk map cannot crash the draw model either.
  assert.deepEqual(
    ui.reactionState("nope", key).map((s) => s.pressed),
    [false, false],
  );
});

test("paintReactionBar is a no-op on a missing or foreign node", () => {
  const ui = loadSmartUi();
  assert.equal(ui.paintReactionBar(null, { a: "up" }, "a"), null);
  // A bar built before the allowlist changed (or a foreign node) must not
  // throw — the panel keeps drawing.
  const stub = { children: [{}] } as unknown as FakeEl;
  assert.doesNotThrow(() => ui.paintReactionBar(stub, { a: "up" }, "a"));
});

// ── source guard ───────────────────────────────────────────────
test("the panel builds reaction bars from the store and never via innerHTML", async () => {
  const src = await readFile(join(PUB, "smartui.js"), "utf8");
  const start = src.indexOf("// ── tier-1 feed reactions (#318)");
  const end = src.indexOf('C["activity-feed"] = function');
  assert.ok(start > 0 && end > start, "the reaction section must exist");
  const section = src.slice(start, end);
  // No markup path: glyphs/labels go through el() (textContent) and
  // setAttribute — `aria-pressed` is an attribute of the data, not a blob of
  // HTML built from it.
  assert.ok(!/innerHTML/.test(section), "no innerHTML in the reaction code");
  assert.match(section, /setAttribute\("aria-pressed"/);
  assert.match(section, /setAttribute\("aria-label"/);
  // The bar is painted from the store on every draw…
  assert.match(section, /paintReactionBar\(bar, map, key\)/);
  // …the row loop builds it from the store (not from the event)…
  assert.match(src, /reactionBar\(ev, reactions, onReact\)/);
  assert.match(src, /bars\.push\(\{ bar, key: reactionKey\(ev\) \}\)/);
  // …a click persists and repaints without changing the rebuild signature…
  assert.match(src, /saveReactions\(feedStorage\(\), REACTION_NS, reactions\)/);
  assert.match(src, /repaintReactions\(\);/);
  // …and the sig-gated rebuild drops the stale bar list before refilling it.
  const rebuild = src.slice(src.indexOf("if (sig !== lastSig)"));
  assert.match(rebuild.slice(0, 400), /bars = \[\];/);
  // The gate stays opt-in: no `"reactions": true` → no store read, no bar.
  assert.match(src, /const reactionsOn = node\.reactions === true;/);
});
