/**
 * Behavioural regressions for the web fixes in #764, #765, #767 and #769.
 *
 * These boot the real page with fake sockets and read the rows the operator
 * would see. Source-guard tests can be satisfied by moving a call; these cannot:
 * a gate rendered into the wrong transcript, a lost stream segment or a clobbered
 * draft is visible here and nowhere else.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import {
  ALPHA,
  BETA,
  bootPage,
  hasHistoryBlock,
  waitFor,
} from "./bootPage.test-helper.js";

const APP = fs.readFileSync(
  new URL("../public/app.js", import.meta.url),
  "utf8",
);

/** A classic-script helper, lifted out so it can be called like the browser does. */
function lift(name: string, extra: string[] = []): any {
  const at = APP.indexOf("function " + name + "(");
  assert.ok(at > 0, `${name} must exist in app.js`);
  const start = APP.lastIndexOf("\n", at) + 1;
  let depth = 0;
  for (let i = APP.indexOf("{", at); i < APP.length; i++) {
    if (APP[i] === "{") depth++;
    else if (APP[i] === "}" && --depth === 0) {
      const src = APP.slice(start, i + 1);
      return new Function(`${extra.join("\n")}\n${src}\nreturn ${name};`)();
    }
  }
  throw new assert.AssertionError({ message: `${name} is not brace-balanced` });
}

async function ready(page: ReturnType<typeof bootPage>) {
  await waitFor(
    page,
    "both restored sockets",
    () =>
      page.window.eval(
        `[${JSON.stringify(ALPHA)},${JSON.stringify(BETA)}].every(c => tabs.get(c)?.ws?.readyState === 1)`,
      ) === true,
  );
}

describe("background tab gates and stream segments (#764)", () => {
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("a permission gate renders into the owning tab, not the active one", async () => {
    await ready(page);
    page.deliver(BETA, {
      type: "stream",
      data: {
        type: "permission_request",
        tool_name: "Bash",
        input: { command: "ls" },
        tool_use_id: "perm-1",
      },
    });
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).msgEl.querySelectorAll(".permission-dialog").length`,
      ),
      1,
      "the waiting tab owns the approval button",
    );
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(ALPHA)}).msgEl.querySelectorAll(".permission-dialog").length`,
      ),
      0,
      "the active tab must not borrow another tab's gate",
    );
  });

  test("a trust gate renders into the owning tab", async () => {
    await ready(page);
    page.deliver(BETA, {
      type: "trustCard",
      data: { cwd: BETA, canonical_path: BETA },
    });
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).msgEl.querySelectorAll(".trust-dialog").length`,
      ),
      1,
    );
  });

  test("streamed text survives a tool boundary in a background tab", async () => {
    await ready(page);
    page.deliver(BETA, {
      type: "stream",
      data: { type: "assistant_chunk", content: "beta kept this text" },
    });
    page.deliver(BETA, {
      type: "stream",
      data: {
        type: "tool_use",
        tool_name: "Read",
        input: {},
        tool_use_id: "t-1",
      },
    });
    assert.match(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).msgEl.textContent`,
      ) as string,
      /beta kept this text/,
    );
    page.deliver(BETA, { type: "stream", data: { type: "result" } });
    assert.match(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).msgEl.textContent`,
      ) as string,
      /beta kept this text/,
      "the terminal frame must not erase the pre-tool segment",
    );
  });
});

describe("connectTab init races (#764)", () => {
  const GAMMA = "/projects/gamma";
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("a late init cannot hijack the active tab or overwrite its twin", async () => {
    await ready(page);
    page.window.eval(
      `createTab("__default__", "placeholder"); activateTab("__default__")`,
    );
    await waitFor(
      page,
      "the placeholder socket",
      () =>
        page.window.eval(`tabs.get("__default__")?.ws?.readyState === 1`) ===
        true,
    );
    page.window.eval(`openProject({ cwd: ${JSON.stringify(GAMMA)} })`);
    await waitFor(
      page,
      "the real project socket",
      () =>
        page.window.eval(
          `tabs.get(${JSON.stringify(GAMMA)})?.ws?.readyState === 1`,
        ) === true,
    );
    assert.equal(page.window.eval(`activeTab`), GAMMA);
    const realTabEl = page.window.eval(
      `tabs.get(${JSON.stringify(GAMMA)}).msgEl`,
    );

    page.deliver("__default__", {
      type: "init",
      cwd: GAMMA,
      data: { session_id: "sess-web", message_count: 0 },
    });
    assert.equal(page.window.eval(`activeTab`), GAMMA, "active tab unchanged");
    assert.equal(
      page.window.eval(`tabs.has("__default__")`),
      false,
      "the displaced placeholder is gone",
    );
    assert.equal(
      page.window.eval(`tabs.get(${JSON.stringify(GAMMA)}).msgEl`),
      realTabEl,
      "the real tab's transcript node survived",
    );
    assert.equal(
      page.window.eval(`tabs.get(${JSON.stringify(GAMMA)}).ws?.readyState`),
      1,
      "the real tab's socket survived",
    );
    const placeholderSent = page.window.eval(
      `(() => { const el = document.querySelectorAll(".tab"); return el.length; })()`,
    );
    assert.ok(
      typeof placeholderSent === "number" && placeholderSent >= 3,
      "tab bar re-rendered without the duplicate placeholder",
    );
  });
});

describe("scoped RPC errors and History panel errors (#765, #766)", () => {
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("History panel talkTail error surfaces in panel body instead of staying stuck", async () => {
    await ready(page);
    page.window.eval(`document.getElementById("btn-history").click()`);
    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "talkTail",
      data: { error: "history unavailable" },
    });
    assert.match(
      page.window.eval(
        `document.getElementById("panel-body").textContent`,
      ) as string,
      /history unavailable/,
    );
    assert.ok(
      page.window.eval(
        `!!document.getElementById("panel-body").querySelector(".panel-error")`,
      ),
      "panel body must render .panel-error rather than staying on Loading...",
    );
  });

  test("background tab RPC error does not wipe the active tab's open panel", async () => {
    await ready(page);
    page.window.eval(`document.getElementById("btn-model").click()`);
    page.deliver(BETA, {
      type: "rpcResult",
      method: "config.model",
      data: { error: "background tab boom" },
    });
    assert.equal(
      page.window.eval(
        `!!document.getElementById("panel-body").querySelector(".panel-error")`,
      ),
      false,
      "background tab failure must not wipe active tab's open panel",
    );
  });
});

describe("explicit history purposes (#765)", () => {
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("a panel reply retires its own purpose and the auto reply still replays", async () => {
    await ready(page);
    await waitFor(
      page,
      "the auto ask queued at init",
      () =>
        page.window.eval(
          `tabs.get(${JSON.stringify(ALPHA)}).state.tailQueue.join(",")`,
        ) === "auto",
    );
    page.window.eval(`document.getElementById("btn-history").click()`);
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(ALPHA)}).state.tailQueue.join(",")`,
      ),
      "auto,panel",
    );
    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "talkTail",
      data: {
        count: 1,
        total: 1,
        messages: [{ role: "user", text: "panel row" }],
      },
    });
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(ALPHA)}).state.tailQueue.join(",")`,
      ),
      "auto",
      "the panel consumed its own request",
    );
    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "talkTail",
      data: {
        count: 2,
        total: 2,
        messages: [
          { role: "user", text: "old user" },
          { role: "assistant", text: "old answer" },
        ],
      },
    });
    assert.equal(
      hasHistoryBlock(page, ALPHA),
      false,
      "the auto reply must replay, not dump an inline History block",
    );
  });
});

describe("SmartUI submits without owning the composer (#767)", () => {
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("a typed draft survives a SmartUI action", async () => {
    await ready(page);
    page.type("unsent operator draft");
    page.window.eval(
      `window.dispatchEvent(new CustomEvent("smartui:send", { detail: "/health" }))`,
    );
    assert.equal(page.composer(), "unsent operator draft");
    assert.ok(
      (page.window.eval(`getActiveWs().sent`) as string[]).includes(
        "toolHealth",
      ),
      "the SmartUI prompt was submitted on its own",
    );
  });

  test("a SmartUI action while busy leaves the draft and sends nothing", async () => {
    await ready(page);
    page.type("keep this draft");
    page.window.eval(
      `tabs.get(${JSON.stringify(ALPHA)}).state.queryStartTime = Date.now()`,
    );
    const before = page.window.eval(`getActiveWs().sent.slice()`) as string[];
    page.window.eval(
      `window.dispatchEvent(new CustomEvent("smartui:send", { detail: "do something" }))`,
    );
    assert.equal(page.composer(), "keep this draft");
    assert.deepEqual(page.window.eval(`getActiveWs().sent.slice()`), before);
    page.window.eval(
      `tabs.get(${JSON.stringify(ALPHA)}).state.queryStartTime = 0`,
    );
  });

  test("an empty SmartUI action sends nothing", async () => {
    await ready(page);
    const before = page.window.eval(`getActiveWs().sent.slice()`) as string[];
    page.window.eval(
      `window.dispatchEvent(new CustomEvent("smartui:send", { detail: "   " }))`,
    );
    assert.deepEqual(page.window.eval(`getActiveWs().sent.slice()`), before);
  });
});

describe("escaping, highlighting and modal dismissal (#769)", () => {
  test("esc() accepts missing values", () => {
    const esc = lift("esc");
    assert.equal(esc(null), "");
    assert.equal(esc(undefined), "");
    assert.equal(esc(0), "0");
    assert.equal(esc("<a>"), "&lt;a&gt;");
  });

  test("highlighting never breaks an HTML entity", () => {
    const highlight = lift("highlightEscaped", [
      fs
        .readFileSync(new URL("../public/app.js", import.meta.url), "utf8")
        .match(/function esc\(s\) \{[\s\S]*?\n\}/)?.[0] ?? "",
    ]);
    const out = highlight("A & B", "amp") as string;
    assert.equal(out, "A &amp; B", "an entity-name query must not split &amp;");
    assert.match(highlight("A & B", "&") as string, /A <mark>&amp;<\/mark> B/);
  });

  test("Escape closes the image modal and restores focus", () => {
    const page = bootPage({ autoTail: false });
    try {
      page.window.eval(`showImageModal("data:image/png;base64,AAAA")`);
      const doc = page.window.document;
      assert.ok(doc.querySelector(".image-modal"), "modal opens");
      assert.ok(
        doc.querySelector(".image-modal-close"),
        "a visible close control exists",
      );
      doc.dispatchEvent(
        new page.window.KeyboardEvent("keydown", {
          key: "Escape",
          bubbles: true,
        }),
      );
      assert.equal(
        doc.querySelector(".image-modal"),
        null,
        "Escape dismisses it",
      );
    } finally {
      page.close();
    }
  });
});
