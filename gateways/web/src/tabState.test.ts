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
  STORAGE_KEY: string;
  MAX_TRANSCRIPT_MESSAGES: number;
  TRIMMED_CLASS: string;
  serializeTabs: (tabs: unknown[], active: string | null) => unknown;
  saveTabState: (
    tabs: unknown[],
    active: string | null,
    storage: Storage | null,
  ) => boolean;
  capTranscript: (options: {
    container: Element | null;
    limit?: number;
    keep?: (el: Element) => boolean;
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
  const rows = (el: Element) =>
    [...el.children].filter((c) => c.id !== undefined);
  const messages = (el: Element) =>
    [...el.children].filter((c) => c.classList.contains("msg"));
  const marker = (el: Element) =>
    el.querySelector(`.${tabs.TRIMMED_CLASS}`) as HTMLElement | null;
  return { window, tabs, transcript, rows, messages, marker };
}

/** A `Storage` double that records writes, and one that fails like a full disk. */
function memoryStorage(fail = false) {
  const written: string[] = [];
  return {
    written,
    storage: {
      setItem(_key: string, value: string) {
        if (fail) throw new Error("QuotaExceededError");
        written.push(value);
      },
      getItem: () => null,
      removeItem: () => {},
    } as unknown as Storage,
  };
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

  test("keeps the reading position when the operator is scrolled up", () => {
    // jsdom reports 0 for every layout value, so the heights are stubbed to the
    // one relationship that matters: the container shrinks by what was removed.
    const { tabs, transcript, window } = page();
    const el = transcript(10);
    let height = 1000;
    Object.defineProperty(el, "scrollHeight", { get: () => height });
    Object.defineProperty(el, "clientHeight", { get: () => 400 });
    el.scrollTop = 100; // 500 from the bottom: reading, not live
    const originalRemove = window.Element.prototype.remove;
    window.Element.prototype.remove = function (this: Element) {
      height -= 100;
      return originalRemove.call(this);
    };
    const trimmed = tabs.capTranscript({ container: el, limit: 4 });
    window.Element.prototype.remove = originalRemove;
    assert.equal(trimmed, 6);
    assert.equal(el.scrollTop, 0, "scrollTop drops by the removed height");
  });

  test("a live view is left to the browser", () => {
    const { tabs, transcript } = page();
    const el = transcript(6);
    Object.defineProperty(el, "scrollHeight", { get: () => 400 });
    Object.defineProperty(el, "clientHeight", { get: () => 400 });
    el.scrollTop = 0; // at the bottom: the browser pins it itself
    tabs.capTranscript({ container: el, limit: 4 });
    assert.equal(el.scrollTop, 0);
  });
});

describe("tab persistence (#721)", () => {
  test("writes the shape the next load reads", () => {
    const { tabs } = page();
    const { storage, written } = memoryStorage();
    const ok = tabs.saveTabState(
      [
        { cwd: "/a", label: "a" },
        { cwd: "/b", label: "b" },
      ],
      "/b",
      storage,
    );
    assert.equal(ok, true);
    assert.equal(written.length, 1);
    assert.deepEqual(JSON.parse(written[0]), {
      tabs: [
        { cwd: "/a", label: "a" },
        { cwd: "/b", label: "b" },
      ],
      active: "/b",
    });
  });

  test("a storage that refuses loses the tab list, not the page", () => {
    const { tabs } = page();
    const { storage } = memoryStorage(true);
    assert.equal(tabs.saveTabState([], null, storage), false);
    assert.equal(tabs.saveTabState([], null, null), false);
  });
});

describe("the app wiring behind the module (#721)", () => {
  const app = read("app.js");
  const html = read("index.html");

  test("`renderTabBar` is never re-assigned", () => {
    // The whole bug in one assertion: a wrapper installed from inside
    // `activateTab` stacks one layer per activation.
    assert.doesNotMatch(app, /renderTabBar\s*=\s*function/);
    assert.doesNotMatch(app, /_prevRenderTabBar|_origRenderTabBar/);
    assert.doesNotMatch(app, /origCreateTab|origCloseTab|origActivateTab/);
    assert.match(app, /function renderTabBar\(\) \{/);
  });

  test("one render persists once, and renders the bar's extras", () => {
    const start = app.indexOf("function renderTabBar() {");
    const body = app.slice(start, app.indexOf("\n}", start));
    assert.match(body, /for \(const extra of tabBarExtras\) extra\(tabBarEl\)/);
    assert.match(body, /saveTabState\(\)/);
    assert.equal(
      body.match(/saveTabState\(\)/g)!.length,
      1,
      "exactly one write per render",
    );
  });

  test("the graph chip is a renderer, not a wrapper", () => {
    assert.match(app, /tabBarExtras\.includes\(renderGraphTabChip\)/);
    assert.match(app, /function renderGraphTabChip\(bar\)/);
  });

  test("every message row goes through the bounded choke point", () => {
    // One `getActiveMsgEl().appendChild` — inside `appendMessageRow`.
    assert.equal(app.match(/getActiveMsgEl\(\)\.appendChild/g)!.length, 1);
    assert.match(app, /function appendMessageRow\(el\) \{/);
    assert.ok(
      app.match(/^\s+appendMessageRow\(el\);/gm)!.length >= 3,
      "each renderer appends through the helper",
    );
    // And a finished query trims the tab it belongs to, not just the active one.
    assert.match(
      app,
      /s\.lastStreamType = "";\s*\n\s*capTranscriptFor\(tab\);/,
    );
  });

  test("the module is loaded, before the app that uses it", () => {
    const loader = html.indexOf('src="tabStore.js"');
    const consumer = html.indexOf('src="app.js"');
    assert.ok(loader > 0, "index.html must load tabStore.js");
    assert.ok(loader < consumer, "app.js uses window.KervanTabs at load");
    assert.match(read("app.js"), /window\.KervanTabs\.saveTabState\(/);
    assert.match(read("app.js"), /window\.KervanTabs\.capTranscript\(/);
  });
});
