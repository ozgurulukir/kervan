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
  MAX_TRANSCRIPT_MESSAGES: number;
  TRIMMED_CLASS: string;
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
  const marker = (el: Element) =>
    el.querySelector(`.${tabs.TRIMMED_CLASS}`) as HTMLElement | null;
  return { window, tabs, transcript, messages, marker };
}

describe("bounded transcript window (#721)", () => {
  test("trims the oldest rows and keeps exactly the limit", () => {
    const { tabs, transcript, messages } = page();
    const el = transcript(10);
    assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 6);
    assert.equal(messages(el).length, 4);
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
    assert.equal(el.querySelectorAll(`.${tabs.TRIMMED_CLASS}`).length, 1);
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
    });
    Object.defineProperty(el, "clientHeight", {
      get: () => frame.clientHeight,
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

  test("compensates the reading position by exactly what was removed", () => {
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    const frame = { scrollHeight: 4000, clientHeight: 400 };
    withLayout(el, frame);
    el.scrollTop = 1000; // 2600 from the bottom: reading, not live
    const originalRemove = window.Element.prototype.remove;
    let writes = 0;
    const proto = window.Element.prototype as unknown as {
      remove: () => void;
    };
    proto.remove = function (this: Element) {
      frame.scrollHeight -= 100; // one removed row is 100px tall
      return originalRemove.call(this);
    };
    Object.defineProperty(el, "scrollTop", {
      get: () =>
        el.dataset.scrollTop === undefined ? 0 : Number(el.dataset.scrollTop),
      set: (v: number) => {
        writes++;
        el.dataset.scrollTop = String(v);
      },
    });
    el.scrollTop = 1000;
    writes = 0;
    try {
      assert.equal(tabs.capTranscript({ container: el, limit: 4 }), 6);
    } finally {
      proto.remove = originalRemove;
    }
    // Six rows × 100px removed above the viewport: the same text stays under it
    // only if scrollTop drops by exactly 600 — not more (the clamp would hide
    // it), not less (the view would jump forward).
    assert.equal(writes, 1, "exactly one scrollTop write");
    assert.equal(el.scrollTop, 400);
  });

  test("never writes a negative position", () => {
    // A trim can remove more content than the operator had scrolled past, so the
    // subtraction has to clamp rather than hand a negative to the setter.
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    const frame = { scrollHeight: 4000, clientHeight: 400 };
    withLayout(el, frame);
    const originalRemove = window.Element.prototype.remove;
    const proto = window.Element.prototype as unknown as { remove: () => void };
    proto.remove = function (this: Element) {
      frame.scrollHeight -= 100;
      return originalRemove.call(this);
    };
    Object.defineProperty(el, "scrollTop", {
      get: () => Number(el.dataset.scrollTop || "0"),
      set: (v: number) => {
        el.dataset.scrollTop = String(v);
      },
    });
    el.scrollTop = 100; // 3500 from the bottom: reading, and 600px are about to go
    try {
      tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      proto.remove = originalRemove;
    }
    assert.equal(el.scrollTop, 0);
  });

  test("a live view is not touched at all", () => {
    // At the bottom the browser pins the view itself when content above is
    // removed; writing scrollTop there would push the newest row out of sight.
    // The heights must actually shrink for this to reach the guard it names —
    // with a static `scrollHeight` the `shrunk > 0` test short-circuits and the
    // assertion holds even with the `atBottom` branch deleted.
    const { tabs, transcript, window } = page();
    const el = transcript(6);
    const frame = { scrollHeight: 400, clientHeight: 400 };
    withLayout(el, frame);
    const originalRemove = window.Element.prototype.remove;
    const proto = window.Element.prototype as unknown as { remove: () => void };
    proto.remove = function (this: Element) {
      frame.scrollHeight -= 100;
      return originalRemove.call(this);
    };
    let writes = 0;
    Object.defineProperty(el, "scrollTop", {
      get: () => 0, // scrollHeight === clientHeight: pinned at the live edge
      set: () => {
        writes++;
      },
    });
    try {
      tabs.capTranscript({ container: el, limit: 4 });
    } finally {
      proto.remove = originalRemove;
    }
    assert.equal(writes, 0, "no compensation while the view is live");
    assert.equal(window.document.querySelectorAll(".msg").length, 4);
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
    assert.equal(el.querySelectorAll(`.${tabs.TRIMMED_CLASS}`).length, 1);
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
    assert.equal(m.querySelector("button")!.tagName, "BUTTON");
  });
});

describe("the app wiring behind the module (#721)", () => {
  const app = read("app.js");
  const html = read("index.html");

  test("`renderTabBar` is never re-assigned", () => {
    // The bug in one assertion: `renderTabBar` is a hoisted declaration, so a
    // wrapper installed from inside `activateTab` stacks one layer per
    // activation. Three such assignments existed; now there are none.
    assert.doesNotMatch(app, /renderTabBar\s*=\s*function/);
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
    assert.doesNotMatch(app, /localStorage\.setItem/);
    assert.doesNotMatch(read("tabStore.js"), /localStorage|kervan-tabs/);
    assert.doesNotMatch(read("tabStore.js"), /saveTabState|serializeTabs/);
  });

  test("the graph chip is a renderer, not a wrapper", () => {
    assert.match(app, /tabBarExtras\.includes\(renderGraphTabChip\)/);
    assert.match(app, /function renderGraphTabChip\(bar\)/);
  });

  test("every message row goes through the bounded choke point", () => {
    // One `getActiveMsgEl().appendChild` — inside `appendMessageRow` — and no
    // append through a captured container reference either.
    assert.equal(app.match(/getActiveMsgEl\(\)\.appendChild/g)!.length, 1);
    assert.doesNotMatch(app, /msgEl\.appendChild/);
    assert.match(app, /function appendMessageRow\(el\) \{/);
    assert.equal(
      app.match(/^\s+appendMessageRow\(el\);$/gm)!.length,
      3,
      "the three `.msg` renderers, and no others",
    );
    // A finished query trims the tab it belongs to, not just the active one, and
    // the window is enforced mid-turn too — `keep` protects the live rows.
    assert.match(
      app,
      /s\.lastStreamType = "";\s*\n\s*capTranscriptFor\(tab\);/,
    );
    // No mid-turn exemption in the caller either: `keep` names the rows a turn is
    // writing, so "streaming, do not trim" is not a thing that can come back.
    const capAt = app.indexOf("function capTranscriptFor(tab) {");
    assert.ok(capAt > 0);
    const capBody = app.slice(capAt, app.indexOf("\n}", capAt));
    assert.doesNotMatch(capBody, /isStreaming/);
    assert.match(capBody, /nearBottomPx: STREAM_STICK_THRESHOLD_PX/);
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
