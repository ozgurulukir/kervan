/** #1200: hostile frames and method names must not become HTML on the client. */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import {
  ALPHA,
  bootPage,
  evalWith,
  waitFor,
  type Page,
} from "./bootPage.test-helper.js";
import { CLOSE_WORKSPACE_NOT_ALLOWED } from "./wsReject.js";

const PUBLIC = new URL("../public/", import.meta.url);
const moduleCode = fs.readFileSync(new URL("tabHistory.js", PUBLIC), "utf8");
const appCode = fs.readFileSync(new URL("app.js", PUBLIC), "utf8");
// The real esc from app.js, not a stand-in: the sink is only safe if the
// escaping the page actually ships is the one under test.
const escSource = appCode.match(/function esc\(s\) \{[\s\S]*?\n\}/);
assert.ok(escSource, "app.js must define esc");
const escFactory = new Function(`${escSource[0]}\nreturn esc;`);
const realEsc = (value: unknown): string => escFactory()(value);

interface TabHistory {
  handleTabTalkTail: (msg: unknown, tab: unknown, purpose: string) => string;
}
interface HistoryWindow {
  KervanTabHistory?: { create: (deps: object) => TabHistory };
}

/** Load the real module with the page's real `esc`, and capture its HTML sink. */
function loadHistory(
  esc: (value: unknown) => string,
  sink: (html: string) => void,
): TabHistory {
  const window: HistoryWindow = {};
  new Function("window", moduleCode)(window);
  assert.ok(window.KervanTabHistory, "tabHistory.js must register itself");
  return window.KervanTabHistory.create({
    getActiveMsgEl: () => ({
      querySelectorAll: () => [{}],
      querySelector: () => null,
    }),
    addUserMessage: () => {},
    addSystemMessage: sink,
    ensureAssistantMessage: () => {},
    ensureTextSegment: () => {},
    renderAssistantText: () => {},
    esc,
    toolLabel: (tool: unknown) => String(tool),
  });
}

async function ready(page: Page) {
  await waitFor(
    page,
    "the active tab's socket",
    () =>
      page.window.eval(
        `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
      ) === true,
  );
}

/** Every transcript in the restored-tab page, not just the first one. */
function transcripts(page: Page) {
  return [...page.window.document.querySelectorAll(".tab-messages")]
    .map((el) => el.innerHTML)
    .join("");
}

describe("client HTML sinks (#1200)", () => {
  test("a hostile history count is escaped by the real esc", () => {
    const said: string[] = [];
    const history = loadHistory(realEsc, (html) => said.push(html));
    const hostile = "<img src=x onerror=window.__pwned=1>";
    const action = history.handleTabTalkTail(
      {
        data: {
          count: hostile,
          total: 7,
          messages: [{ role: "user", text: "hello" }],
        },
      },
      { state: {}, msgEl: { querySelector: () => null } },
      "panel",
    );
    assert.equal(action, "inline");
    assert.equal(said.length, 1);
    assert.match(said[0], /&lt;img src=x onerror=window\.__pwned=1&gt;/);
    assert.doesNotMatch(said[0], /<img/);
    assert.match(said[0], /History/);
  });

  test("a hostile compactDone frame renders numbers, not an element", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page);
      page.deliver(ALPHA, {
        type: "compactDone",
        data: {
          tokens_before: "<img src=x onerror=window.__pwned=1>",
          tokens_after: "42",
        },
      });
      const html = transcripts(page);
      assert.match(html, /Compacted: 0/);
      assert.match(html, /42 tokens/);
      assert.doesNotMatch(html, /<img/);
      assert.equal(page.window.document.querySelectorAll("img").length, 0);
      assert.equal(page.window.eval("window.__pwned"), undefined);
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });

  test("a parked tab escapes a hostile RPC method name", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page);
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await waitFor(
        page,
        "the tab to park",
        () =>
          page.window.eval(
            `Boolean(tabs.get(${JSON.stringify(ALPHA)}).terminal)`,
          ) === true,
      );
      const hostile = "<img src=x onerror=window.__pwned=1>";
      evalWith(page, { method: hostile }, "panelRpc(ctx.method)");
      const html = transcripts(page);
      assert.match(html, /&lt;img src=x onerror=window\.__pwned=1&gt;/);
      assert.doesNotMatch(html, /<img/);
      assert.match(html, /press Retry/);
      assert.equal(page.window.document.querySelectorAll("img").length, 0);
      assert.equal(page.window.eval("window.__pwned"), undefined);
    } finally {
      page.close();
    }
  });
});
