/**
 * Tab persistence and the bounded transcript window (#721).
 *
 * The bug these pin was not a wrong value but a *shape*: `renderTabBar` was
 * re-assigned as a wrapper from `activateTab`, from module level and again from
 * the graph visualizer's init, so each activation stacked another layer — one
 * render wrote `localStorage` once per activation, through a closure chain that
 * only grew. A source assertion cannot see that (the text is the same every
 * time), so the behaviour is executed here against `public/tabStore.js` and the
 * app-side wiring is asserted separately.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM } from "jsdom";

const read = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

type TabsApi = {
  capTranscript: (options: {
    container: Element | null;
    limit?: number;
    keep?: (el: Element) => boolean;
    nearBottomPx?: number;
    onOpenHistory?: () => void;
  }) => number;
};

/** A document with `tabStore.js` executed in it, as the page's `<script>` does. */
function page() {
  const dom = new JSDOM("<!doctype html><div id='host'></div>", {
    // `outside-only` gives `window.eval` a real window to run in — without it
    // the evaluated module cannot even see `window` (#721).
    runScripts: "outside-only",
    url: "https://example.invalid/",
  });
  dom.window.eval(read("tabStore.js"));
  const { window } = dom;
  const tabs = (window as unknown as { KervanTabs: TabsApi }).KervanTabs;
  const host = window.document.getElementById("host")!;
  /** A transcript with `n` rows, text 0..n-1, in DOM order. */
  const transcript = (n: number) => {
    const el = window.document.createElement("div");
    for (let i = 0; i < n; i++) {
      const row = window.document.createElement("div");
      row.className = "msg assistant";
      row.textContent = String(i);
      el.appendChild(row);
    }
    host.appendChild(el);
    return el;
  };
  const messages = (el: Element) =>
    [...el.children].filter((c) => c.classList.contains("msg"));
  // The class is a stylesheet contract too (`style.css` styles it), so the test
  // spells it out rather than importing it from the module's internals.
  const marker = (el: Element) =>
    el.querySelector(".transcript-trimmed") as HTMLElement | null;
  return { window, tabs, transcript, messages, marker };
}

describe("bounded transcript window (#721)", () => {
  test("trims the oldest rows and keeps exactly the limit", () => {
    const { tabs, transcript, messages } = page();
    const el = transcript(10);
    assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 6);
    assert.equal(el.querySelectorAll(".msg").length, 4);
    assert.deepEqual(
      messages(el).map((m) => m.textContent),
      ["6", "7", "8", "9"],
      "the newest rows are the ones that stay",
    );
  });

  test("marks where the dropped rows went, once, above everything else", () => {
    const { tabs, transcript, marker } = page();
    const el = transcript(10);
    tabs.capTranscript({ container: el, limit: 4 });
    tabs.capTranscript({ container: el, limit: 4 });
    assert.ok(marker(el), "the marker must exist");
    assert.equal(el.querySelectorAll(".transcript-trimmed").length, 1);
    assert.equal(el.firstElementChild, marker(el), "one marker, at the top");
  });

  test("renders no button unless a handler is supplied", () => {
    // A control that does nothing is worse than no control (wire-or-remove).
    const { tabs, transcript, marker } = page();
    const withoutHandler = transcript(3);
    tabs.capTranscript({ container: withoutHandler, limit: 2 });
    assert.equal(marker(withoutHandler)!.querySelector("button"), null);

    let opened = 0;
    const withHandler = transcript(3);
    tabs.capTranscript({
      container: withHandler,
      limit: 2,
      onOpenHistory: () => opened++,
    });
    const button = marker(withHandler)!.querySelector("button")!;
    assert.equal(button.textContent, "Open History");
    button.click();
    assert.equal(opened, 1, "the marker opens the archive");
  });

  test("never drops the row it is told to keep", () => {
    const { tabs, transcript, messages } = page();
    const el = transcript(10);
    const first = messages(el)[0];
    tabs.capTranscript({
      container: el,
      limit: 3,
      keep: (row) => row === first,
    });
    const kept = messages(el);
    assert.equal(kept.length, 3);
    assert.ok(kept.includes(first), "the streaming/pending row survives");
    assert.equal(kept[kept.length - 1].textContent, "9");
  });

  test("is a no-op at or below the limit", () => {
    const { tabs, transcript, messages, marker } = page();
    const el = transcript(4);
    assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 0);
    assert.equal(messages(el).length, 4);
    assert.equal(marker(el), null, "no marker without a trim");
    assert.equal(
      tabs.capTranscript({ container: null }),
      0,
      "no container, no work",
    );
  });

  test("does not count the marker as a message", () => {
    const { tabs, transcript, messages, marker } = page();
    const el = transcript(6);
    tabs.capTranscript({ container: el, limit: 5 });
    const before = messages(el).length;
    assert.equal(before, 5);
    assert.equal(tabs.capTranscript({ container: el, limit: 5 }), 0);
    assert.ok(marker(el));
    assert.equal(messages(el).length, 5, "the marker is not a `.msg`");
  });

  /**
   * jsdom reports 0 for every layout value, so the heights are stubbed to the one
   * relationship that matters: the container shrinks by exactly what was removed.
   */
  function withLayout(
    el: Element,
    frame: { scrollHeight: number; clientHeight: number },
  ) {
    Object.defineProperty(el, "scrollHeight", {
      get: () => frame.scrollHeight,
      configurable: true,
    });
    Object.defineProperty(el, "clientHeight", {
      get: () => frame.clientHeight,
      configurable: true,
    });
  }

  test("a protected row cannot defer the bound forever", () => {
    // The old `if (isStreaming) return 0` exempted a whole turn. `keep` protects
    // specific rows instead, so the excess is trimmed as soon as the protected
    // rows are no longer the only candidates — and it never loops or stalls.
    const { tabs, transcript, messages } = page();
    const el = transcript(10);
    const live = messages(el)[0];
    // Ten rows, two allowed: eight go, and the protected row is not one of them —
    // it is skipped, so the rows that survive are the protected one and the tail.
    assert.equal(
      tabs.capTranscript({ container: el, limit: 2, keep: (r) => r === live }),
      8,
    );
    assert.deepEqual(
      messages(el).map((m) => m.textContent),
      ["0", "9"],
      "the protected row plus the newest row",
    );
    // A second call is not fooled into removing the protected row either.
    assert.equal(
      tabs.capTranscript({ container: el, limit: 2, keep: (r) => r === live }),
      0,
    );
    assert.equal(messages(el).length, 2);
  });

  /**
   * Give an element the scroll geometry and a `scrollTo` like the one a browser
   * provides, and record every correction. `scrollTop` deliberately has no
   * setter: the container sets `scroll-behavior: smooth`, so a bare assignment
   * animates the correction instead of applying it — assigning must fail loudly
   * rather than pass as a correction.
   */
  function withScroll(
    el: Element,
    frame: { scrollHeight: number; clientHeight: number },
    start?: number,
    markerPx = 0,
  ) {
    withLayout(el, frame);
    // The marker is real content: it makes the transcript taller, which is why
    // the module has to measure the shrink after inserting it.
    Object.defineProperty(el, "scrollHeight", {
      get: () =>
        frame.scrollHeight +
        (markerPx && el.querySelector(".transcript-trimmed") ? markerPx : 0),
    });
    const calls: { top: number; behavior?: string }[] = [];
    let top = start ?? 0;
    const maxScroll = () =>
      Math.max(
        0,
        frame.scrollHeight +
          (markerPx && el.querySelector(".transcript-trimmed") ? markerPx : 0) -
          frame.clientHeight,
      );
    Object.defineProperty(el, "scrollTop", {
      // A browser clamps: the moment rows above go, the offset cannot exceed the
      // new scroll range. Reading it back *then* and subtracting the shrink again
      // would move the reader by twice the eviction.
      get: () => Math.min(top, maxScroll()),
      configurable: true,
    });
    (el as unknown as { scrollTo: (a: ScrollToOptions) => void }).scrollTo = (
      arg,
    ) => {
      calls.push({ top: arg.top as number, behavior: arg.behavior as string });
      top = arg.top as number;
    };
    return calls;
  }

  /** Every `remove()` shrinks the transcript by `px`, as real rows do. */
  function shrinkOnRemove(
    window: { Element: { prototype: object } },
    frame: { scrollHeight: number },
    px: number,
  ) {
    const proto = window.Element.prototype as unknown as {
      remove: () => void;
    };
    const original = proto.remove;
    proto.remove = function (this: Element) {
      frame.scrollHeight -= px;
      return original.call(this);
    };
    return () => {
      proto.remove = original;
    };
  }

  test("compensates the reading position by exactly what was removed", () => {
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    const frame = { scrollHeight: 4000, clientHeight: 400 };
    // 2600 from the bottom: reading, not live.
    const calls = withScroll(el, frame, 1000);
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 6);
    } finally {
      restore();
    }
    // Six rows × 100px removed above the viewport: the same text stays under it
    // only if the position drops by exactly 600 — not more (the clamp would hide
    // it), not less (the view would jump forward).
    assert.equal(calls.length, 1, "exactly one correction");
    assert.equal(calls[0].top, 400);
    // `instant` is not a detail: `scroll-behavior: smooth` on the container would
    // animate the correction, so the text still travels for the length of the
    // animation — the one thing a compensation exists to prevent.
    assert.equal(calls[0].behavior, "instant");
  });

  test("never scrolls to a negative position", () => {
    // A trim can remove more content than the operator had scrolled past, so the
    // subtraction has to clamp rather than hand a negative to the browser.
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    const frame = { scrollHeight: 4000, clientHeight: 400 };
    const calls = withScroll(el, frame, 100); // 3500 from the bottom
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      restore();
    }
    assert.equal(calls.length, 1);
    assert.equal(calls[0].top, 0);
  });

  test("a live view is pinned to the new bottom", () => {
    // At the bottom the removed height comes off the scroll range, so the view is
    // already at the new bottom; correcting there would push the newest row out of
    // sight. The heights must actually shrink for this to reach the guard it
    // names — with a static `scrollHeight` the `shrunk > 0` test short-circuits
    // and the assertion holds even with the `atBottom` branch deleted.
    const { tabs, transcript, window } = page();
    const el = transcript(6);
    const frame = { scrollHeight: 400, clientHeight: 400 };
    const calls = withScroll(el, frame, 0);
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      restore();
    }
    // The browser's clamp lands a live view at the bottom when the eviction is
    // larger than the distance left, but not when it is smaller — so the module
    // pins explicitly instead of relying on it.
    assert.equal(calls.length, 1, "one pin while the view is live");
    assert.equal(
      calls[0].top,
      frame.scrollHeight,
      "pinned to the new content end",
    );
    assert.equal(el.scrollTop, 0, "which is the bottom, once clamped");
    assert.equal(window.document.querySelectorAll(".msg").length, 4);
  });

  test("a live view is not scrolled when the removal changed no height", () => {
    // The at-bottom branch has its own guard. Without it, every trim of a live
    // view issues a scroll even when nothing moved — which on a hidden tab with a
    // shown-by-css container is a real `scrollTo(0)` on a transcript the operator
    // cannot see.
    const { tabs, transcript, window } = page();
    const el = transcript(8);
    const frame = { scrollHeight: 400, clientHeight: 400 }; // at the bottom
    const calls = withScroll(el, frame, 0);
    const restore = shrinkOnRemove(window, frame, 0); // rows had no height
    let removed = 0;
    try {
      removed = tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      restore();
    }
    assert.equal(removed, 4, "the rows still went");
    assert.equal(calls.length, 0, "and nothing moved, so nothing scrolled");
  });

  test("a transcript already inside the window is not trimmed", () => {
    // The production path: `app.js` passes no `limit`, so the default 300 meets a
    // handful of rows on every render. Without the `rows.length <= limit` guard the
    // loop starts at a negative `remaining`, never reaches `remaining === 0`, and
    // removes EVERY row — a permanently blank transcript.
    const { tabs, transcript } = page();
    const el = transcript(4);
    assert.equal(tabs.capTranscript({ container: el, limit: 5 }), 0);
    assert.equal(el.querySelectorAll(".msg").length, 4);
    assert.equal(el.querySelectorAll(".transcript-trimmed").length, 0);
    // …and exactly at the limit, too: the boundary belongs to the window.
    const { tabs: tabs2, transcript: transcript2 } = page();
    const full = transcript2(5);
    assert.equal(tabs2.capTranscript({ container: full, limit: 5 }), 0);
    assert.equal(full.querySelectorAll(".msg").length, 5);
  });

  test("no correction when the removal changed no height", () => {
    // A hidden tab, a `display:none` container, or rows that were already
    // zero-height: nothing moved, so nothing may be scrolled.
    const { tabs, transcript } = page();
    const el = transcript(8);
    const calls = withScroll(
      el,
      { scrollHeight: 4000, clientHeight: 400 },
      1000,
    );
    assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 4);
    assert.equal(calls.length, 0);
  });

  test("the near-bottom band is the caller's, and inclusive", () => {
    // The app passes its own streaming band so one page has one "near the bottom"
    // number; a module default would be a second, invisible one.
    const atBand = page();
    const a = atBand.transcript(6);
    const frameA = { scrollHeight: 1000, clientHeight: 400 };
    // 1000 - 500 - 400 === 100: exactly the band. The rows must really shrink, or
    // `shrunk > 0` short-circuits and the band is never consulted at all.
    const callsA = withScroll(a, frameA, 500);
    const restoreA = shrinkOnRemove(atBand.window, frameA, 100);
    try {
      // scrollHeight - scrollTop - clientHeight === 100: inside the band.
      atBand.tabs.capTranscript({ container: a, limit: 4, nearBottomPx: 100 });
    } finally {
      restoreA();
    }
    assert.equal(callsA.length, 1, "equal to the band is live: pinned");
    assert.equal(callsA[0].top, frameA.scrollHeight);

    const pastBand = page();
    const b = pastBand.transcript(6);
    const frame = { scrollHeight: 1000, clientHeight: 400 };
    const callsB = withScroll(b, frame, 499); // one px past the band
    const restoreB = shrinkOnRemove(pastBand.window, frame, 100);
    try {
      pastBand.tabs.capTranscript({
        container: b,
        limit: 4,
        nearBottomPx: 100,
      });
    } finally {
      restoreB();
    }
    assert.equal(callsB.length, 1, "past the band is compensated, not pinned");
    assert.equal(callsB[0].top, 499 - 200);
  });

  test("the default window is the module's own 300 rows", () => {
    // The headline number of the feature, exercised without a caller-supplied
    // limit: a caller that forgets one still gets a bound.
    const { tabs, transcript, messages } = page();
    const el = transcript(305);
    assert.equal(tabs.capTranscript({ container: el }), 5);
    assert.equal(messages(el).length, 300);
  });

  test("an over-limit transcript with nothing removable claims nothing", () => {
    const { tabs, transcript, messages, marker } = page();
    const el = transcript(4);
    assert.equal(
      tabs.capTranscript({ container: el, limit: 2, keep: () => true }),
      0,
    );
    assert.equal(messages(el).length, 4);
    assert.equal(marker(el), null, "no marker when no row was dropped");
  });

  test("compensates from the position the reader had, not the clamped one", () => {
    // The browser clamps `scrollTop` to the new scroll range as the rows go. The
    // module has to subtract from the offset it sampled before the mutation;
    // subtracting from the clamped one moves the reader by the eviction twice.
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    const frame = { scrollHeight: 4000, clientHeight: 400 }; // max 3600
    const calls = withScroll(el, frame, 3500); // 100 from the bottom: past the band
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      assert.equal(tabs.capTranscript({ container: el, limit: 6 }), 4);
    } finally {
      restore();
    }
    // 3500 - 400. The clamped reading would be 3200 - 400 === 2800.
    assert.equal(calls.length, 1);
    assert.equal(calls[0].top, 3100);
  });

  test("the marker's own height is part of the shrink", () => {
    // It is inserted above the viewport, so measuring the shrink before adding it
    // leaves the reader one marker-height off on the first trim of a tab.
    const { tabs, transcript, window } = page();
    const el = transcript(6);
    const frame = { scrollHeight: 2000, clientHeight: 400 };
    const calls = withScroll(el, frame, 1000, 50); // marker is 50px tall
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 2);
    } finally {
      restore();
    }
    // 200 removed above, 50 of marker added back: the content below moved 150.
    assert.equal(calls.length, 1);
    assert.equal(calls[0].top, 850);
  });

  test("a marker taller than the evicted row still corrects", () => {
    // A short user row goes and the 150px marker takes its place: the content
    // below moved DOWN, which `shrunk > 0` would treat as "nothing happened".
    const { tabs, transcript, window } = page();
    const el = transcript(6);
    const frame = { scrollHeight: 2000, clientHeight: 400 };
    const calls = withScroll(el, frame, 1000, 150);
    const restore = shrinkOnRemove(window, frame, 100);
    try {
      assert.equal(tabs.capTranscript({ container: el, limit: 5 }), 1);
    } finally {
      restore();
    }
    assert.equal(calls.length, 1);
    assert.equal(calls[0].top, 1050);
  });

  test("a rejected scroll never fails the trim", () => {
    // The DOM is already trimmed when the correction runs, so a browser that
    // refuses the scroll must not take the caller's render (or its send) down.
    // The geometry has to make `shrunk` non-zero, or the correction is never
    // attempted and this asserts nothing.
    const { tabs, transcript, window } = page();
    const el = transcript(8);
    const frame = { scrollHeight: 4000, clientHeight: 400 };
    withScroll(el, frame, 1000);
    let attempted = 0;
    (el as unknown as { scrollTo: () => void }).scrollTo = () => {
      attempted++;
      throw new TypeError("bad option");
    };
    const restore = shrinkOnRemove(window, frame, 100);
    let removed = 0;
    try {
      removed = tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      restore();
    }
    assert.equal(attempted, 1, "the correction really was attempted");
    assert.equal(removed, 4, "and the trim still reports what it removed");
  });

  test("the module's own near-bottom default is 48px", () => {
    // Callers pass their own band, so the default is only reachable when one does
    // not — a value nothing can observe is a value that drifts.
    const live = page();
    const a = live.transcript(6);
    const frameA = { scrollHeight: 1000, clientHeight: 400 };
    const callsA = withScroll(a, frameA, 552); // 48 from the bottom: exactly the band
    const restoreA = shrinkOnRemove(live.window, frameA, 100);
    try {
      live.tabs.capTranscript({ container: a, limit: 4 });
    } finally {
      restoreA();
    }
    assert.equal(callsA.length, 1, "48 is still live: pinned");
    assert.equal(callsA[0].top, frameA.scrollHeight);

    const past = page();
    const b = past.transcript(6);
    const frameB = { scrollHeight: 1000, clientHeight: 400 };
    const callsB = withScroll(b, frameB, 551); // 49
    const restoreB = shrinkOnRemove(past.window, frameB, 100);
    try {
      past.tabs.capTranscript({ container: b, limit: 4 });
    } finally {
      restoreB();
    }
    assert.equal(callsB.length, 1, "49 is not: compensated");
    assert.equal(callsB[0].top, 551 - 200);
  });

  test("the marker keeps exactly one Open History button", () => {
    const { tabs, transcript, window, marker } = page();
    const el = transcript(6);
    for (let i = 0; i < 3; i++) {
      const row = window.document.createElement("div");
      row.className = "msg assistant";
      el.appendChild(row);
      tabs.capTranscript({ container: el, limit: 4, onOpenHistory: () => {} });
    }
    assert.equal(
      marker(el)!.querySelectorAll("button").length,
      1,
      "one control, not one per trim",
    );
  });

  test("appends a marker once even when the trim repeats", () => {
    const { tabs, transcript, marker, window } = page();
    const el = transcript(8);
    tabs.capTranscript({ container: el, limit: 3 });
    const afterFirst = marker(el);
    // A trim at the limit early-returns, so the reuse branch needs a *second*
    // real trim: append a row, then trim again.
    for (let i = 0; i < 3; i++) {
      const row = window.document.createElement("div");
      row.className = "msg assistant";
      row.textContent = "new " + i;
      el.appendChild(row);
      assert.equal(tabs.capTranscript({ container: el, limit: 3 }), 1);
    }
    assert.equal(el.querySelectorAll(".transcript-trimmed").length, 1);
    assert.equal(marker(el), afterFirst, "the same marker node is reused");
    assert.equal(el.firstElementChild, afterFirst, "and it stays at the top");
  });

  test("the marker is inert for assistive tech and keeps its button focusable", () => {
    const { tabs, transcript, marker } = page();
    const el = transcript(4);
    tabs.capTranscript({ container: el, limit: 2, onOpenHistory: () => {} });
    const m = marker(el)!;
    // The transcript container is the live region (`a11y.js` stamps `role="log"`
    // on it), so an announced note would read as a message from the assistant.
    assert.equal(m.getAttribute("aria-live"), "off");
    assert.equal(m.getAttribute("role"), "note");
    // The note has to say something: a strip with only a button claims nothing.
    assert.match(m.textContent || "", /not kept in this window/);
    const button = m.querySelector("button") as HTMLButtonElement;
    assert.equal(button.tagName, "BUTTON");
    // `tagName` alone would pass for a control nobody can reach.
    assert.equal(button.disabled, false);
    assert.equal(button.hidden, false);
    // Not asserted: CSS reachability (`display`/`visibility`). jsdom applies no
    // stylesheet, so `tabIndex` reads 0 whatever the sheet says. The stylesheet
    // side is pinned by the `.transcript-trimmed-open` rule instead.
  });

  test("a marker created without a handler gains one later", () => {
    // `ensureTrimMarker` is exported and callable on its own, and a note with no
    // way back is worse than no note — the early return must still add the
    // button when a handler finally arrives.
    const { tabs, transcript, window, marker } = page();
    const el = transcript(4);
    tabs.capTranscript({ container: el, limit: 2 });
    assert.equal(marker(el)!.querySelector("button"), null);
    const row = window.document.createElement("div");
    row.className = "msg assistant";
    el.appendChild(row);
    let opened = 0;
    assert.equal(
      tabs.capTranscript({
        container: el,
        limit: 2,
        onOpenHistory: () => opened++,
      }),
      1,
    );
    assert.equal(el.querySelectorAll(".transcript-trimmed").length, 1);
    const button = marker(el)!.querySelector("button")!;
    button.dispatchEvent(new window.Event("click"));
    assert.equal(opened, 1);
  });

  test("the marker is found by identity even when something is prepended", () => {
    // Position-based detection would insert a second marker the moment any other
    // module puts a banner at the top of the transcript.
    const { tabs, transcript, window, marker } = page();
    const el = transcript(8);
    tabs.capTranscript({ container: el, limit: 3 });
    const first = marker(el);
    const banner = window.document.createElement("div");
    banner.className = "system-banner";
    el.insertBefore(banner, el.firstChild);
    const row = window.document.createElement("div");
    row.className = "msg assistant";
    el.appendChild(row);
    assert.equal(tabs.capTranscript({ container: el, limit: 3 }), 1);
    assert.equal(el.querySelectorAll(".transcript-trimmed").length, 1);
    assert.equal(marker(el), first);
  });
});

describe("the app wiring behind the module (#721)", () => {
  const app = read("app.js");
  const html = read("index.html");
  // This file's own prose quotes the code it guards, so a "is it still there"
  // check has to read the code and not the comments about it.
  const code = app
    .replace(/\/\*[\s\S]*?\*\//g, "")
    // Trailing comments too, not just whole-line ones: `foo(); // bar` survives a
    // line-anchored strip, and then every substring assertion on `code` can be
    // satisfied by a comment while the call it names is gone. The `[^:"']` guard
    // keeps `http://` and `"…://…"` intact, which is also the limit of a text
    // stripper: a `//` glued to a quote, or a string literal holding the text this
    // file matches on, is not distinguishable from code by regex. The defence
    // against THAT is the shape of each assertion — whole lines at a known indent,
    // slices bounded to a case or a branch — never the stripper alone.
    .replace(/(^|[^:"'])\/\/.*$/gm, "$1");

  test("`renderTabBar` is never re-assigned", () => {
    // The bug in one assertion: `renderTabBar` is a hoisted declaration, so a
    // wrapper installed from inside `activateTab` stacks one layer per
    // activation. Three such assignments existed; now there are none.
    // Any assignment, not `= function`: `renderTabBar = (...a) => f(...a)` and
    // `renderTabBar = ((f) => (...a) => f(...a))(renderTabBar)` are the same bug
    // in other clothes. `(?!=)` keeps `==`/`===` comparisons out of it.
    assert.doesNotMatch(app, /renderTabBar\s*=(?!=)/);
    // Nor may anything capture the reference to build a wrapper from: that is
    // the first half of every wrapper, whatever the variable is called.
    assert.doesNotMatch(app, /(?:const|let|var)\s+\w+\s*=\s*renderTabBar\b/);
    assert.doesNotMatch(app, /_prevRenderTabBar|_origRenderTabBar/);
    assert.doesNotMatch(app, /origCreateTab|origCloseTab|origActivateTab/);
    assert.match(app, /function renderTabBar\(\) \{/);
    assert.match(app, /const tabBarExtras = \[\];/);
  });

  test("the bar's extras run once per render, after the session tabs", () => {
    const start = app.indexOf("function renderTabBar() {");
    const body = app.slice(start, app.indexOf("\n}", start));
    assert.equal(
      body.match(/for \(const extra of tabBarExtras\)/g)!.length,
      1,
      "one extras loop per render",
    );
    // The exact line, at the function's own indent: `extra()` without the bar
    // leaves `renderGraphTabChip` an early-return no-op, and moving the loop
    // inside `tabs.forEach` would draw one chip per session tab. Both keep the
    // count and the ordering below, so those two assertions cannot catch them.
    assert.match(
      body,
      /^ {2}for \(const extra of tabBarExtras\) extra\(tabBarEl\);$/m,
    );
    assert.ok(
      body.indexOf("tabBarEl.appendChild(el)") <
        body.indexOf("for (const extra of tabBarExtras)"),
      "session tabs first, then the extras",
    );
  });

  test("the dead tab persistence is gone, not re-armed", () => {
    // `localStorage["kervan-tabs"]` was written on every mutation and read by
    // nothing (restoring tabs is #723). The write and the `renderTabBar` wrapper
    // that existed to call it are deleted rather than left as a claim.
    // The key survives only in the comment that explains the deletion, so the
    // assertion is on the write, not on the string.
    // Any write, not `setItem`: the deleted code wrote the key by subscript
    // (`localStorage["kervan-tabs"] = ...`), which this must also refuse.
    assert.doesNotMatch(
      code,
      /localStorage\s*(?:\.\s*\w+|\[[^\]]*\])\s*=(?!=)/,
    );
    // …and the method forms, which are not assignments: the deleted write is
    // re-armable as `localStorage.setItem("kervan-tabs", …)` in one line.
    assert.doesNotMatch(
      code,
      /localStorage\s*\.\s*(?:setItem|removeItem|clear)\b/,
    );
    assert.doesNotMatch(read("tabStore.js"), /localStorage|kervan-tabs/);
    assert.doesNotMatch(read("tabStore.js"), /saveTabState|serializeTabs/);
  });

  test("the graph chip is a renderer, not a wrapper", () => {
    assert.match(app, /tabBarExtras\.includes\(renderGraphTabChip\)/);
    // …and it is actually registered: the `includes` guard alone matches forever
    // after the push is deleted, and the chip silently disappears.
    assert.match(app, /tabBarExtras\.push\(renderGraphTabChip\)/);
    assert.match(app, /function renderGraphTabChip\(bar\)/);
  });

  test("every message row goes through the bounded choke point", () => {
    // One `getActiveMsgEl().appendChild` — inside `appendMessageRow` — and no
    // append through a captured container reference either.
    assert.equal(app.match(/getActiveMsgEl\(\)\.appendChild/g)!.length, 1);
    // Every route to the transcript we know how to spell, banned; the list is
    // enumerative, so the comment claims what it covers and no more.
    assert.doesNotMatch(app, /msgEl\.appendChild/);
    // The fallback container is reachable by its own name too, and a captured
    // reference is the same bypass with a different left-hand side.
    assert.doesNotMatch(app, /messagesEl\.appendChild/);
    assert.doesNotMatch(app, /messagesEl\.append\(/);
    assert.doesNotMatch(app, /getActiveMsgEl\(\)\.append\(/);
    assert.doesNotMatch(app, /getActiveMsgEl\(\)\.insertBefore\(/);
    assert.doesNotMatch(app, /getActiveMsgEl\(\)\.prepend\(/);
    assert.doesNotMatch(app, /getActiveMsgEl\(\)\.replaceChildren\(/);
    assert.doesNotMatch(app, /getActiveMsgEl\(\)\.insertAdjacentHTML\(/);
    assert.match(app, /function appendMessageRow\(el\) \{/);
    // …and the three row renderers all end there, by name: a count of three call
    // sites is satisfied by any three, so each renderer is checked for its own.
    for (const renderer of [
      "addUserMessage(text, imageDataUrls, docNames)",
      "ensureAssistantMessage()",
      "addSystemMessage(html)",
    ]) {
      const start = app.indexOf("function " + renderer + " {");
      assert.ok(start > 0, renderer + " is still a renderer");
      const body = app.slice(start, app.indexOf("\n}\n", start));
      assert.match(body, /appendMessageRow\(el\);/, renderer + " trims");
    }
    // …and the choke point really trims. This is the only place the window is
    // enforced *during* a turn, which the issue names as the only time it matters.
    const rowAt = code.indexOf("function appendMessageRow(el) {");
    assert.ok(rowAt > 0);
    const rowBody = code.slice(rowAt, code.indexOf("\n}", rowAt));
    // The whole statement, at the function's own indent: a bare `match` is
    // satisfied by `tabs.size > 1 && capTranscriptFor(…)`, by `?:`, or by a
    // wrapper — every one of which re-arms the mid-turn exemption one level up
    // from `capTranscriptFor`, where the `return` count cannot see it.
    // The statement as the whole line, at the indent the append above it uses —
    // relative, so moving the function cannot redden this, while a guard (which
    // Prettier must then reindent; `npx prettier --check .` is the gate) cannot
    // hide behind the anchor.
    const indentOf = (line: string) => line.match(/^ */)![0];
    const capLine = rowBody.match(
      /^ *capTranscriptFor\(tabs\.get\(activeTab\)\);$/m,
    );
    const appendLine = rowBody.match(
      /^ *getActiveMsgEl\(\)\.appendChild\(el\);$/m,
    );
    assert.ok(
      capLine && appendLine,
      "both statements stand alone on their line",
    );
    assert.equal(
      indentOf(capLine![0]),
      indentOf(appendLine![0]),
      "the choke point trims at the renderer's own indent",
    );
    assert.doesNotMatch(rowBody, /\bif\s*\(/, "and holds no condition");
    // Appended first, then trimmed: swapped, every message settles at
    // `limit + 1` and the window is off by one for the life of the tab.
    assert.ok(
      rowBody.indexOf("appendChild") < rowBody.indexOf("capTranscriptFor"),
      "append, then cap",
    );
    assert.equal(
      app.match(/^\s+appendMessageRow\(el\);$/gm)!.length,
      3,
      "the three `.msg` renderers, and no others",
    );
    // A finished query trims the tab it belongs to, not just the active one, and
    // the window is enforced mid-turn too — `keep` protects the live rows.
    // Inside `case "result"` and not merely somewhere at that indent: the pair
    // pasted intact into any other case satisfies an indent-and-adjacency match.
    const resultAt = code.indexOf('case "result":');
    assert.ok(resultAt > 0);
    const resultBody = code.slice(
      resultAt,
      code.indexOf('case "error":', resultAt),
    );
    assert.match(
      resultBody,
      /^ {6}resetTurnState\(s, "No result reported"\);\n {6}capTranscriptFor\(tab\);$/m,
      "unguarded, and next to the trim it precedes",
    );
    // Every path that ends or restarts a turn retires the calls it left pending:
    // `keep` treats a pending call as "this row is in use", so a leaked entry pins
    // its row for the life of the tab and the window stops being one. Seven: a new
    // submit, abort, the reconnect reconcile, a `result` frame, an `error` frame, a
    // Clear, and a `submitDone` that settles a turn whose terminal never came (its
    // label is the notice it writes, so it is counted as a call, not as a literal).
    // One implementation, so the clearing is counted once (in the helper) and the
    // *sites* are counted separately — a comment that names the call cannot stand in
    // for it, because comments are stripped first.
    assert.equal(code.match(/s\.pendingTools\.clear\(\);/g)!.length, 1);
    // Every site by label, not by total: delete one and duplicate another and the
    // count still reads the same, with a leaked entry on the path nothing asserts.
    // A whole line, so a trailing `// retirePendingTools(…)` cannot stand in for
    // the call — the comment stripper is line-anchored and sees neither. The `result`
    // frame reaches the helper through `resetTurnState`, which forwards the label.
    for (const label of [
      "Superseded by a new turn",
      "Aborted",
      "Errored",
      "No result reported",
      "Turn ended while reconnecting",
      "Cleared",
    ])
      assert.match(
        code,
        new RegExp(
          '^ *(?:retirePendingTools|resetTurnState)\\(s, "' + label + '"\\);$',
          "m",
        ),
        label + " retires, on its own line",
      );
    // …and the ones that reach the helper: four literal labels at their own sites,
    // two more handed to `resetTurnState`, the helper's own forwarding call, and the
    // settle that passes its notice as the label.
    assert.equal(code.match(/retirePendingTools\(s, "/g)!.length, 4);
    // The definition, the helper's forwarding call, and the four literal sites.
    assert.equal(code.match(/retirePendingTools\(s, /g)!.length, 6);
    // The helper marks before it clears: a card whose call died reads "Running…"
    // for the life of the tab otherwise.
    const helperAt = code.indexOf("function retirePendingTools(s, label) {");
    assert.ok(helperAt > 0);
    const helper = code.slice(helperAt, code.indexOf("\n}", helperAt));
    assert.match(helper, /for \(const tool of s\.pendingTools\.values\(\)\)/);
    assert.match(helper, /if \(!body\) continue;/);
    // `getActiveState()` returns `{}` when the active tab is gone, and this is the
    // one caller that reaches its state through that fallback.
    assert.match(helper, /if \(!s\.pendingTools\) return;/);
    assert.match(helper, /body\.textContent = "\\u2717 " \+ label;/);
    assert.ok(
      helper.indexOf("body.textContent") <
        helper.indexOf("s.pendingTools.clear()"),
      "marked while the entries are still in hand",
    );
    // The error frame is the one that used to clear ten lines after the row whose
    // append trims, so its ordering is asserted as ordering: a gap-bounded
    // `assert.match` says "somewhere in this case", which is the bug.
    const errorAt = code.indexOf('case "error":');
    assert.ok(errorAt > 0);
    const errorBody = code.slice(
      errorAt,
      code.indexOf('case "state_update"', errorAt),
    );
    const errorRetire = errorBody.indexOf('retirePendingTools(s, "Errored")');
    assert.ok(errorRetire > 0, "the error frame retires its dead calls");
    assert.ok(
      errorRetire < errorBody.indexOf("ensureAssistantMessage().innerHTML +="),
      "before the error row, whose append trims",
    );
    // …and outside any `isActive()`: the frame lands on every tab of the session,
    // and a background tab's leaked entry pins its row for the life of the tab, so
    // `if (isActive()) { retire… }` is the same bug with the ordering intact.
    assert.match(
      code,
      /^ {6}retirePendingTools\(s, "Errored"\);$/m,
      "at the case's own indent",
    );
    assert.doesNotMatch(
      errorBody,
      /if \(isActive\(\)\)[\s\S]{0,40}retirePendingTools/,
    );
    // A `tool_result` that lands while its tab is in the background is skipped by
    // the renderer, so the map has to be retired there without it — and its card
    // must stop claiming the call is still running. Asserted statement by
    // statement: a gap-bounded regex swallows the marking block whole, so
    // deleting it (or guarding it with the `isActive()` this branch is the else
    // of) leaves the assertion green and the card lying.
    const bgAt = code.indexOf("Result not shown");
    assert.ok(bgAt > 0);
    const del = "s.pendingTools.delete(e.tool_use_id);";
    const bgStart = code.lastIndexOf("else {", bgAt);
    const bgBranch = code.slice(bgStart, code.indexOf(del, bgAt) + del.length);
    // The slice is the branch, not a widening of the file: an unanchored start
    // would silently swallow the helper's own `body.textContent`.
    assert.ok(bgBranch.startsWith("else {"));
    assert.ok(bgBranch.length < 700, "the slice stays inside the branch");
    // Which card, not just what is written on it: `values().next().value` marks
    // whatever happened to be pending, and every other assertion here passes.
    assert.match(
      bgBranch,
      /get\(e\.tool_use_id\)/,
      "the card this result names",
    );
    assert.doesNotMatch(
      bgBranch,
      /values\(\)/,
      "not whatever happened to be pending",
    );
    assert.match(bgBranch, /if \(body\) \{/, "no condition can skip the mark");
    assert.match(
      bgBranch,
      /body\.className =\s*"tool-body " \+ \(e\.is_error \? "tool-result-err" : "tool-result-ok"\);/,
      "the result's own verdict, not a blanket failure",
    );
    assert.match(
      bgBranch,
      /body\.textContent =\s*\(e\.is_error \? "\\u2717" : "\\u2713"\) \+/,
    );
    assert.ok(
      bgBranch.indexOf("body.textContent") <
        bgBranch.lastIndexOf("s.pendingTools.delete"),
      "marked while the entry is still in hand",
    );
    // No mid-turn exemption in the caller either, and not by banning one word:
    // an early return IS an exemption, so the function may only have the two it
    // needs (the null guard and the module call). `if (tab.state.currentAssistantEl)
    // return 0;` — the exemption in other clothes — fails here.
    const capAt = code.indexOf("function capTranscriptFor(tab) {");
    assert.ok(capAt > 0);
    const capBody = code.slice(capAt, code.indexOf("\n}", capAt));
    assert.equal(capBody.match(/\breturn\b/g)!.length, 2);
    assert.match(capBody, /if \(!tab\) return 0;/);
    assert.match(capBody, /return \(\s*window\.KervanTabs\?\.capTranscript\(/);
    // The predicate is the protection, so it is asserted, not assumed: dropping
    // it makes the streaming row and every in-flight tool card trimmable.
    // The tab's own container and the tab's own calls: `getActiveMsgEl()` here
    // would trim the wrong transcript while a background tab's query finishes.
    assert.match(capBody, /container: tab\.msgEl,/);
    assert.match(capBody, /\[\.\.\.tab\.state\.pendingTools\.values\(\)\]/);
    // Adjacency, so `keep: (row) => true || …` cannot pass: the predicate's first
    // clause has to be the very next thing after the arrow. Adjacency alone is not
    // enough — `… || true ||` keeps it and makes every row untrimmable — so no
    // short-circuit constant may appear in the predicate at all.
    // The predicate's whole shape, closed: `|| pending.length > 0` (or `|| 1`,
    // `|| row.isConnected`) is a mid-turn exemption inside the predicate, which is
    // exactly where this PR moved the exemption out of — and it satisfies any
    // assertion that only pins the first clause.
    assert.match(
      capBody,
      /keep: \(row\) =>\n *row === tab\.state\.currentAssistantEl \|\|\n *pending\.some\(\(tool\) => tool && tool\.el && row\.contains\(tool\.el\)\),\n/,
    );
    // `contains` is the whole test: a pending entry whose row is already gone is
    // false for every row, so an `isConnected` conjunct could not change an
    // outcome — the defence is clearing the map, asserted just below.
    assert.match(
      capBody,
      /pending\.some\(\(tool\) => tool && tool\.el && row\.contains\(tool\.el\)\)/,
    );
    // …and no sibling exemption: `limit: queryStartTime > 0 ? MAX : undefined`
    // turns the bound off for the whole turn while every assertion above holds.
    assert.doesNotMatch(
      capBody,
      /limit:|queryStartTime|isStreaming|pendingTools\.size/,
    );
    assert.match(capBody, /nearBottomPx: STREAM_STICK_THRESHOLD_PX/);
    assert.match(
      capBody,
      /onOpenHistory: \(\) => \$\("btn-history"\)\?\.click\(\)/,
    );
  });

  test("the transcript opts out of the browser's own scroll anchoring", () => {
    // `overflow-anchor: none` is load-bearing, not decoration: with anchoring on,
    // the browser also corrects the position when rows above the viewport vanish,
    // and the module's correction lands on top of it — the text moves by the
    // removed height even though the module did its arithmetic right. jsdom has
    // no layout, so the stylesheet is the only place this can be pinned.
    const css = read("style.css");
    // One occurrence in the whole sheet: a later `#content-split .tab-messages`
    // rule could otherwise re-enable anchoring on the very container this guards.
    assert.equal(css.match(/overflow-anchor/g)!.length, 1);
    const start = css.indexOf(".tab-messages {");
    assert.ok(start > 0);
    const block = css.slice(start);
    const rule = block.slice(0, block.indexOf("}"));
    assert.match(rule, /overflow-anchor:\s*none;/);
    assert.match(rule, /scroll-behavior:\s*smooth;/);
  });

  test("a submit is refused while a turn is live, not merged into it", () => {
    // A live turn's tool calls still have results coming, and a `smartui` action
    // button submits through the input `setBusy` disables. A second submit would
    // append a user row the daemon refuses (session busy, -32001) *after* wiping
    // the live turn's `currentText`/`currentAssistantEl`/`_streamCache`, so the
    // running answer would continue into a second bubble under a prompt that was
    // never sent. The whole path is refused, early, before the row is appended.
    const at = code.indexOf("function sendMessage(");
    assert.ok(at > 0);
    const body = code.slice(at, code.indexOf("\n}\n", at));
    const guard = body.indexOf("if (s.queryStartTime > 0) {");
    const row = body.indexOf("addUserMessage(");
    const reset = body.indexOf('s.currentText = "";');
    assert.ok(guard > 0, "the turn-in-progress guard exists");
    assert.ok(guard < row, "before the user row is appended");
    assert.ok(guard < reset, "and before the live turn's state is reset");
    assert.match(
      body.slice(guard, row),
      /^if \(s\.queryStartTime > 0\) \{\n[^}]*\breturn;\n *\}/m,
    );
    // Visible where the operator is looking: a `smartui` send has no composer
    // nearby, and the status line lives in a sidebar that can be closed.
    assert.match(body.slice(guard, row), /addSystemMessage\(/);
    // Retiring is then unconditional: the guard above guarantees no live turn.
    assert.match(
      body,
      /^ {2}retirePendingTools\(s, "Superseded by a new turn"\);$/m,
    );
  });

  test("a refusal is written when its tab comes forward, not into another tab", () => {
    // `submitNotice` is stamped on the tab the socket belongs to. Writing the row
    // from the frame would put one tab's failure into whichever transcript is on
    // screen — and the transcript of the tab that submitted would stay silent about
    // a message that never left. So the frame PARKS it and `activateTab` writes it
    // through `addSystemMessage`, the same choke point as every other row. Written
    // and never read is dead state (wire-or-remove); read and never cleared repeats
    // the row on every activation.
    const at = code.indexOf("function activateTab(cwd) {");
    assert.ok(at > 0);
    const body = code.slice(at, code.indexOf("\n}\n", at));
    const parked = body.indexOf("tab.state.submitNotice");
    assert.ok(parked > 0, "activation reads what the refusal parked");
    assert.match(body, /^ {2}if \(tab\.state\.submitNotice\) \{$/m);
    assert.match(body, /^ {4}addSystemMessage\(/m);
    assert.match(body, /^ {4}tab\.state\.submitNotice = null;$/m);
    assert.ok(
      body.indexOf("addSystemMessage(", parked) > parked,
      "the row is appended, not just read",
    );
    // The WRITERS: the refusal, and the settle that never got a terminal frame.
    // Each is a per-tab state write, never a DOM write.
    assert.equal(code.match(/s\.submitNotice = (?!null)/g)!.length, 2);
    // The cap is not bypassed on the way in: activation itself caps, and the row
    // goes through the renderer that trims.
    assert.match(body, /^ {2}capTranscriptFor\(tab\);$/m);
  });

  test("a refused submit gives this tab its composer back", () => {
    // Two tabs share one session and the daemon permits one submitter, so the
    // other tab's message is refused (`session busy`, -32001). The gateway names
    // that refusal on the socket that submitted (`submitRejected`) because no
    // stream event follows and "nothing arrived yet" cannot be told apart from a
    // slow model by looking at three state fields — a heuristic that also matched
    // three legitimate live-turn states (awaiting the first token, reattached
    // mid-turn, first output was a background tool call).
    const at = code.indexOf('case "submitRejected": {');
    assert.ok(at > 0, "the refusal frame is handled");
    const caseBody = code.slice(at, code.indexOf("\n    }\n", at));
    const reset = caseBody.indexOf("s.queryStartTime = 0;");
    const released = caseBody.indexOf("setBusy(false);");
    assert.ok(reset > 0, "the turn this tab claimed is given back");
    assert.ok(reset < released, "state first, then the composer");
    assert.match(caseBody, /s\.currentText = "";/, "and its buffer");
    // Two surfaces: the row is where a sighted operator looks, the status line is
    // the live region a screen reader announces (the transcript is muted mid-turn).
    assert.match(caseBody, /addSystemMessage\(/);
    assert.match(caseBody, /setStatus\(/);
    // No cross-tab sweep: the frame arrives per connection, so nothing loops over
    // `tabs` — a loop released genuinely running turns in other tabs.
    assert.doesNotMatch(code, /releaseUnstartedTurn/);
    assert.doesNotMatch(caseBody, /for \(const tab of tabs\.values\(\)\)/);
    // The state resets are per-tab; the DOM calls are global (composer, the
    // appended row, the status line, and `setBusy` strips `aria-busy` off the
    // ACTIVE tab's log). Un-gated, a refusal that lands while another tab is on
    // screen hides that tab's abort button mid-turn and writes this tab's failure
    // into its transcript. So: 6-indent for state, 8-indent for DOM, behind one
    // `if (isActive()) {`.
    assert.match(caseBody, /^ {6}s\.queryStartTime = 0;$/m);
    assert.match(caseBody, /^ {6}if \(isActive\(\)\) \{$/m);
    // …and every DOM write sits INSIDE it: a bare `assert.match` for the call is
    // satisfied by a call one indent out, which is the un-gated bug.
    assert.match(caseBody, /^ {8}setBusy\(false\);$/m);
    assert.match(caseBody, /^ {8}addSystemMessage\($/m);
    // Only park the notice when the tab is in the background; otherwise
    // switching away and back would print the same notice a second time.
    assert.match(caseBody, /^ {6}\} else \{\n {8}s\.submitNotice = /m);
    assert.match(caseBody, /^ {8}setStatus\(/m);
    assert.match(caseBody, /^ {8}setStatus\(/m);
    assert.ok(
      caseBody.indexOf("if (isActive()) {") <
        caseBody.indexOf("setBusy(false);"),
      "every DOM call sits behind the gate",
    );
  });

  test("a resolved submit with no terminal frame settles the tab", () => {
    // `submitMessage` also resolves with `{status:"error"}` when the turn's stream
    // closed without a terminal event (`STREAM_CLOSED`). No `result`/`error` frame
    // follows, and `submitDone` was dropped on the floor — the same stuck composer
    // this PR exists to remove, on a different path. It settles on ANY resolved
    // submit while the tab still believes a turn is running: a tab can only have one
    // submit in flight, so a resolution without a terminal frame means the frame is
    // not coming, whatever the status says. Gating on the status would leave the
    // project-switched tab — whose terminal was dropped as stamp-mismatched —
    // spinning forever.
    const at = code.indexOf('case "submitDone":');
    assert.ok(at > 0, "the frame is handled");
    const body = code.slice(at, code.indexOf("\n    }\n", at));
    assert.match(body, /^ {6}if \(s\.queryStartTime > 0\) \{$/m);
    assert.match(body, /^ {8}resetTurnState\(s, notice\);$/m);
    assert.match(body, /^ {8}if \(isActive\(\)\) \{$/m);
    assert.match(body, /^ {10}setBusy\(false\);$/m);
    assert.match(body, /^ {8}\} else \{\n {10}s\.submitNotice = notice;$/m);
    // The status still chooses the wording — the two cases are told apart in the
    // row the user reads, even though both settle.
    assert.match(body, /msg\.data\?\.status === "error"/);
    assert.match(body, /"The turn finished without a result frame"/);
    // …and the dead cards are marked, not silently forgotten: `resetTurnState`'s
    // label is what the retire site uses.
    assert.match(
      body,
      /retirePendingTools\(s, label\);|resetTurnState\(s, notice\);/,
    );
  });

  test("one reset serves every way a turn ends", () => {
    // Clear is allowed again the moment `queryStartTime` is 0, and it only nulls
    // `_thinkingEl`. A terminal that leaves `thinkingText` and `_currentTextEl`
    // behind hands the next turn a stale buffer to append to and a detached node to
    // render into. Three paths end a turn — a `result` frame, an `error` frame, and
    // a `submitDone` whose terminal never arrived — and they share ONE
    // implementation, so a field added to the list is added once and a terminal that
    // forgets it cannot exist. The reset is asserted on the helper (every field) and
    // on each terminal (the call), because a copy pasted into a second terminal is
    // exactly the drift this shape removes.
    const helperAt = code.indexOf("function resetTurnState(s, label) {");
    assert.ok(helperAt > 0, "the shared reset exists");
    const helper = code.slice(helperAt, code.indexOf("\n}\n", helperAt));
    for (const line of [
      's.currentText = "";',
      's.thinkingText = "";',
      "s._thinkingEl = null;",
      "s._currentTextEl = null;",
      "s.isStreaming = false;",
      "s.toolCount = 0;",
      "s.loopNum = 0;",
      "s.loopToolCount = 0;",
      's.lastStreamType = "";',
      "s.currentAssistantEl = null;",
      "s.queryStartTime = 0;",
    ])
      assert.match(
        helper,
        new RegExp(
          "^ {2}" + line.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "$",
          "m",
        ),
        "the shared reset resets " + line,
      );
    // The live affordances go while their nodes are still in hand: a background
    // tab's terminal skips `flushStreamSegment` (it is `isActive()`-gated), so
    // nulling the pointers first leaves a caret and a thinking pulse animating for
    // the life of the tab.
    assert.match(helper, /^ {2}clearStreamAffordances\(s\);$/m);
    assert.ok(
      helper.indexOf("clearStreamAffordances(s);") <
        helper.indexOf("s._thinkingEl = null;"),
      "before the pointers are dropped",
    );
    // The retire is the helper's last act and only when it is told which dead turn
    // this is: the reconnect reconcile resets a turn the gateway says ended and
    // retires with its own label, so a hardcoded label here would speak for it.
    assert.match(helper, /^ {2}if \(label\) retirePendingTools\(s, label\);$/m);
    assert.ok(
      helper.indexOf("s.queryStartTime = 0;") <
        helper.indexOf("retirePendingTools(s, label)"),
      "retires after the turn is marked over",
    );

    // One implementation, four callers — the definition plus exactly four calls:
    // the three terminals and the reconnect reconcile. A fifth is a hand-rolled
    // copy of the field list, which is what the helper exists to prevent.
    assert.equal(
      code.match(/resetTurnState\(/g)!.length,
      5,
      "the shared reset is called from every path that ends a turn",
    );
    const resultAt = code.indexOf('case "result":');
    const errorAt = code.indexOf('case "error":', resultAt);
    const stateAt = code.indexOf('case "state_update"', errorAt);
    const doneAt = code.indexOf('case "submitDone":');
    assert.ok(resultAt > 0 && errorAt > resultAt && stateAt > errorAt);
    assert.ok(doneAt > 0, "the submit settle is handled");
    const bodies: Record<string, string> = {
      result: code.slice(resultAt, errorAt),
      error: code.slice(errorAt, stateAt),
      submitDone: code.slice(doneAt, code.indexOf("\n    }\n", doneAt)),
    };
    // `result` retires the calls that never got an answer; the other two pass no
    // label because their retire already happened, ahead of the row they append.
    assert.match(
      bodies.result,
      /^ {6}resetTurnState\(s, "No result reported"\);$/m,
    );
    assert.match(bodies.error, /^ {6}resetTurnState\(s\);$/m);
    assert.match(bodies.submitDone, /^ {8}resetTurnState\(s, notice\);$/m);
    // The composer is un-busied by the ACTIVE tab only — the scheduler and the
    // busy flag are global, so a background terminal touching them would clear the
    // indicator of the tab the user is actually looking at.
    for (const [name, body] of Object.entries(bodies))
      assert.match(
        body,
        /^ {6,8}if \(isActive\(\)\) setBusy\(false\);$|^ {10}setBusy\(false\);$/m,
        name + " un-busies the active tab",
      );
    // The render scheduler is global too, so only the active tab's error frame
    // cancels the queued rAF — and it does so before the pointers go.
    assert.match(
      bodies.error,
      /^ {6}if \(isActive\(\)\) cancelStreamRender\(\);$/m,
    );
  });

  test("the reconnect reconcile retires only the turn it just reset", () => {
    // The sixth site retires the calls of a turn that the gateway says ended while
    // this tab was detached. Moved anywhere else in `handleTabInitMessage` — the
    // top of the handler, say — it would retire a turn the reconcile just decided
    // is still live, and its rows would lose the protection that keeps them.
    const at = code.indexOf("function handleTabInitMessage(");
    assert.ok(at > 0);
    const body = code.slice(at, code.indexOf("\n}\n", at));
    const resetAt = body.indexOf("if (reconcile.reset) {");
    assert.ok(resetAt > 0, "the branch exists");
    // The reset is the SHARED one, with this path's own label — a second copy of the
    // field list here is a copy that drifts, and the affordance classes inside the
    // helper go while the nodes they sit on are still in hand.
    const retired = body.indexOf(
      'resetTurnState(s, "Turn ended while reconnecting")',
    );
    assert.ok(retired > resetAt, "inside it");
    // Bounded to the block itself: a lazy `[\s\S]*?` crosses the branch's closing
    // brace, so a 4-indent block *after* it satisfied the old shape.
    const branch = body.slice(resetAt, body.indexOf("\n  }", resetAt));
    assert.match(
      branch,
      /^ {4}resetTurnState\(s, "Turn ended while reconnecting"\);$/m,
      "inside the branch",
    );
    // …and it is the only reset in it, so the label cannot be handed over twice.
    assert.equal(branch.match(/resetTurnState\(/g)!.length, 1);
  });

  test("clearing the transcript clears what pointed into it", () => {
    // `getActiveMsgEl().innerHTML = ""` removes the cards but leaves their entries
    // in the map: every later mark then writes into a detached node and
    // `capTranscriptFor` pays for a pending lookup that protects nothing. The
    // streaming pointers survive too, so the rest of a live turn renders into the
    // tree that was just thrown away.
    const at = code.indexOf("function clearTranscript() {");
    assert.ok(at > 0, "both clear surfaces share one implementation");
    const body = code.slice(at, code.indexOf("\n}\n", at));
    // Refused while a turn is live: the answer exists only in `currentText`, the
    // daemon keeps streaming into it, and the next chunk re-renders the buffer
    // into a fresh bubble — a mid-turn Clear would delete the question and replay
    // the answer. It would also destroy a permission card the turn waits on.
    const guard = body.indexOf("if (s.queryStartTime > 0) {");
    assert.ok(guard > 0, "the turn-in-progress guard exists");
    assert.ok(guard < body.indexOf('retirePendingTools(s, "Cleared")'));
    // The guard's own `return`, not any later one: the refusal block is the shape.
    assert.match(
      body.slice(guard),
      /^if \(s\.queryStartTime > 0\) \{\n[^}]*\breturn;\n *\}/m,
    );
    // The refusal is a transcript row, not the sidebar status line: the sidebar is
    // a closed drawer on a phone, and the click that triggers this is a sidebar
    // button, which closes it — a refusal nobody can read is a dead control.
    assert.match(body, /addSystemMessage\(\s*"\\u26A0 A turn is running/);
    assert.match(body, /setStatus\(\s*"A turn is running/);
    assert.match(body, /retirePendingTools\(s, "Cleared"\);/);
    for (const pointer of [
      "s.currentAssistantEl = null;",
      "s._currentTextEl = null;",
      "s._thinkingEl = null;",
      "s._streamCache = null;",
    ])
      assert.ok(body.includes(pointer), pointer);
    assert.match(body, /getActiveMsgEl\(\)\.innerHTML = "";/);
    assert.ok(
      body.indexOf('retirePendingTools(s, "Cleared")') <
        body.indexOf('getActiveMsgEl().innerHTML = ""'),
      "retired while the nodes still exist, then wiped",
    );
    // At the function's own indent — not inside the refusal branch, where it would
    // clear the map only when the Clear was refused and never on a real one.
    assert.match(body, /^ {2}retirePendingTools\(s, "Cleared"\);$/m);
    // Wired at both surfaces, and the wipe itself appears nowhere else: a second
    // unguarded wipe is the same bug without the retirement.
    assert.equal(app.match(/getActiveMsgEl\(\)\.innerHTML = "";/g)!.length, 1);
    assert.match(code, /if \(t === "\/clear"\) \{\s*\n\s*clearTranscript\(\);/);
    assert.match(code, /\$\("btn-clear"\)\.onclick = clearTranscript;/);
  });

  test("abort retires the calls it kills, before the trim it triggers", () => {
    // A source assertion, and only that: `app.js` needs a socket to run. What it
    // can see is the ordering that matters — the cards are marked, the map is
    // cleared, and only then is the "Aborted" row appended (that append trims,
    // and a clear after it would leave the dead turn's rows protected).
    const at = code.indexOf("function doAbort() {");
    assert.ok(at > 0);
    const body = code.slice(at, code.indexOf("\n}", at));
    const retired = body.indexOf('retirePendingTools(s, "Aborted");');
    const announced = body.indexOf('addSystemMessage("\\u26A0 Aborted");');
    assert.ok(retired > 0, "the dead calls are retired");
    assert.ok(announced > retired, "and only then is the row appended");
  });

  test("the marker's Open History control is styled to be reachable", () => {
    // The button is the only route from a trimmed window to the earlier messages,
    // so a rule that hides it would take the whole affordance away.
    const css = read("style.css");
    // Every declaration of the class, not just the first: it is already restated
    // in the 44px touch-target block, and a later rule of equal specificity wins.
    const declarations = [
      ...css.matchAll(/\.transcript-trimmed-open[^{]*\{([^}]*)\}/g),
    ].map((m) => m[1]);
    assert.ok(declarations.length >= 1);
    for (const decl of declarations)
      assert.doesNotMatch(decl, /display:\s*none|visibility:\s*hidden/);
    assert.match(declarations[0], /cursor:\s*pointer/);
  });

  test("the marker itself is visible, and Open History is a real id", () => {
    // The button styling was already guarded; the container it sits in was not, so
    // `display: none` on the marker rule hides the affordance whole.
    const css = read("style.css");
    // The class exactly, not a prefix: `[^{]*` would let `.transcript-trimmed-open`
    // satisfy this check while the marker's own rule was deleted, and a qualified
    // selector is where hiding rules actually turn up.
    // Comments stripped first: they would otherwise ride along inside `[^{}]+`
    // and the marker's own selector would read "/* … */ .transcript-trimmed".
    // Every `.transcript-trimmed` rule in the sheet, found by scanning the class
    // name and then brace-matching its block — a `[^{}]+\{` capture cannot see a
    // rule nested in `@media` (the at-rule eats the selector), and that is exactly
    // where a narrow-viewport `display: none` would be written.
    const sheet = css.replace(/\/\*[\s\S]*?\*\//g, "");
    const markers: { selector: string; decl: string }[] = [];
    for (
      let at = sheet.indexOf(".transcript-trimmed");
      at >= 0;
      at = sheet.indexOf(".transcript-trimmed", at + 1)
    ) {
      // Skip `-open`/`-foo`, and skip an occurrence inside a declaration block
      // (a selector's class name is always followed by `{` before the next `}`).
      if (/[-\w]/.test(sheet[at + 19] || "")) continue;
      const nextBrace = sheet.indexOf("{", at);
      const nextClose = sheet.indexOf("}", at);
      if (nextBrace < 0 || (nextClose >= 0 && nextClose < nextBrace)) continue;
      const open = sheet.indexOf("{", at);
      if (open < 0) continue;
      let depth = 0,
        close = -1;
      for (let i = open; i < sheet.length; i++) {
        if (sheet[i] === "{") depth++;
        else if (sheet[i] === "}" && --depth === 0) {
          close = i;
          break;
        }
      }
      if (close < 0) continue;
      markers.push({
        // The selector is what precedes the brace back to the previous rule or
        // at-rule boundary, so `@media (…) {` prefixes drop out.
        selector: sheet
          .slice(Math.max(sheet.lastIndexOf("}", at), open - 120), open)
          .split(/[{};]/)
          .pop()!
          .trim(),
        decl: sheet.slice(open + 1, close),
      });
    }
    assert.ok(markers.length >= 1, "the marker has a rule");
    // The box itself: the bare class, matched by SELECTOR. Filtering the declaration
    // block by content (as this did) hid `.transcript-trimmed-open` behind its own
    // `cursor: pointer` — and would equally hide a qualified rule carrying
    // `cursor: pointer` and `display: none`.
    const box = markers.filter((r) => r.selector === ".transcript-trimmed");
    assert.equal(box.length, 1, "one marker box rule");
    assert.match(box[0].decl, /flex-wrap:\s*wrap/);
    // Hiding is refused on EVERY rule that selects the marker, however qualified or
    // nested: `#content-split .transcript-trimmed` and a `@media`-nested
    // `.transcript-trimmed` both beat the box rule.
    for (const r of markers) {
      // The idioms we can spell — a collapse to zero in any of its dimensions, a
      // filter that erases, a `content-visibility` skip, a clip, an off-screen
      // indent, a transparent foreground. The list is enumerative by construction
      // (CSS can hide in ways nobody has written yet); what it must not be is three
      // spellings of the same idea, which is what it was: `height:\s*0\b` never
      // matches the natural `height: 0px`, and `scaleY(0)`, `font-size: 0`,
      // `filter: opacity(0)` and `color: transparent` all passed it.
      const HIDES =
        /display:\s*none|visibility:\s*hidden|opacity:\s*0(?:\.\d+)?\b|filter:\s*(?:opacity|blur)\(\s*0|(?:max-)?(?:height|width):\s*0(?:px|em|rem|%)?\b|font-size:\s*0(?:px|em)?\b|content-visibility:\s*hidden|transform:\s*scale(?:Y|X|3d)?\(\s*0|clip-path:\s*(?:inset\(100%|circle\(0)|text-indent:\s*-\d{3,}|color:\s*transparent/;
      assert.doesNotMatch(r.decl, HIDES);
    }
    // The marker's only route back is `$("btn-history")?.click()`: rename that id
    // and the handler is a silent no-op on a control nobody can see. A button, and
    // a bound handler, or the marker offers a control that does nothing.
    assert.match(html, /<button id="btn-history"/);
    assert.match(code, /\$\("btn-history"\)\.onclick = /);
  });

  test("the module is loaded, before the app that uses it", () => {
    const loader = html.indexOf('src="tabStore.js"');
    const consumer = html.indexOf('src="app.js"');
    assert.ok(loader > 0, "index.html must load tabStore.js");
    assert.ok(loader < consumer, "app.js uses window.KervanTabs at load");
    assert.match(app, /window\.KervanTabs\?\.capTranscript\(/);
    // The module's exports are the surface the app uses, nothing decorative.
    assert.match(read("tabStore.js"), /window\.KervanTabs = \{/);
  });
});
