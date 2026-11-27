/**
 * The prompt a refused submit must not eat (#741).
 *
 * These boot the real page and read the one composer every tab shares, because the
 * two bugs this file exists for both survived a source-text suite: `mergeComposer`
 * was destructured off the factory's *result* while the module published it as a
 * static, so the restore threw `TypeError` on every page and the prompt was lost;
 * and `activateTab` restored a tab's draft unconditionally while parking only when
 * the tab actually changed, so clicking the tab you were already on wiped it.
 *
 * Rows and composer text are read back from the live document. Nothing here
 * matches source text.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import { ALPHA, BETA, bootPage, waitFor } from "./bootPage.test-helper.js";

/** What the gateway sends when the daemon answers `-32001`: busy, not broken. */
const busyRefusal = (message = "Another turn is already running") => ({
  type: "submitRejected",
  message,
  busy: true,
  code: -32001,
});

/** The turn's terminal, in the shape the daemon streams it. */
const resultFrame = { type: "stream", data: { type: "result" } };

const notice = (page: ReturnType<typeof bootPage>) =>
  page.window.eval(
    `document.getElementById("status-text")?.textContent || ""`,
  ) as string;

const state = (page: ReturnType<typeof bootPage>, cwd: string, expr: string) =>
  page.window.eval(
    `(() => { const s = tabs.get(${JSON.stringify(cwd)}).state; return ${expr}; })()`,
  );

const open = (page: ReturnType<typeof bootPage>, cwd: string) =>
  page.window.eval(`openProject({ cwd: ${JSON.stringify(cwd)} })`);

describe("a refused prompt comes back to the composer (#741)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  /** One submit that the daemon refuses, in the tab named `cwd`. */
  async function refuse(cwd: string, prompt: string, draft = "") {
    open(page, cwd);
    page.type(prompt);
    page.window.eval(`sendMessage()`);
    page.type(draft);
    page.deliver(cwd, busyRefusal());
  }

  /** The turn's terminal, so the next scenario starts from an idle tab. */
  const settle = (cwd: string) => page.deliver(cwd, resultFrame);

  test("the prompt is restored, and the tab is left usable", async () => {
    await waitFor(
      page,
      "the first tab's socket",
      () =>
        page.window.eval(
          `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
        ) === true,
    );
    await refuse(ALPHA, "deploy the fix");
    assert.equal(page.composer(), "deploy the fix", "the prompt is back");
    assert.equal(
      state(page, ALPHA, "s.queryStartTime > 0"),
      true,
      "a -32001 IS proof of a live turn: the tab goes busy instead of arguing",
    );
    assert.match(notice(page), /already running/);
    settle(ALPHA);
  });

  test("text typed after the refusal stays first, the prompt below it", async () => {
    await refuse(ALPHA, "deploy the fix", "and the tests");
    assert.equal(
      page.composer(),
      "and the tests\n\ndeploy the fix",
      "the draft is not destroyed to restore the refusal",
    );
    settle(ALPHA);
  });

  test("clicking the tab that is already open keeps the composer", async () => {
    // `activateTab` is re-entrant onto the current tab (a tab click, the active
    // project in the sidebar, openHome). It must not restore a stale draft over
    // what the operator is typing.
    page.type("half-written");
    open(page, ALPHA);
    assert.equal(page.composer(), "half-written");
  });

  test("each tab keeps its own draft", async () => {
    open(page, BETA);
    assert.equal(page.composer(), "", "a fresh tab starts empty");
    page.type("beta work");
    open(page, ALPHA);
    assert.equal(page.composer(), "half-written", "alpha's draft is back");
    open(page, BETA);
    assert.equal(page.composer(), "beta work");
  });

  test("a background tab's refusal is parked, then handed back on activation", async () => {
    // BETA is on screen; ALPHA is the tab whose socket is refused.
    open(page, ALPHA);
    page.type("alpha prompt");
    page.window.eval(`sendMessage()`);
    open(page, BETA);
    page.deliver(ALPHA, busyRefusal());
    assert.equal(
      page.composer(),
      "beta work",
      "the tab on screen keeps its draft: one composer, and it is BETA's",
    );
    assert.equal(
      state(page, ALPHA, "s.refusedText"),
      "alpha prompt",
      "the refusal is parked on its own tab",
    );
    open(page, ALPHA);
    assert.equal(
      page.composer(),
      "half-written\n\nalpha prompt",
      "activation hands it back, below anything typed meanwhile",
    );
    settle(ALPHA);
  });

  test("a non-busy refusal still restores the prompt and re-enables sending", async () => {
    page.type("another prompt");
    page.window.eval(`sendMessage()`);
    page.deliver(ALPHA, { type: "submitRejected", message: "daemon is gone" });
    assert.equal(page.composer(), "another prompt", "the prompt is back");
    assert.equal(
      page.window.eval(
        `document.getElementById("btn-send")?.style.display !== "none"`,
      ),
      true,
      "the composer is usable again: #725 was the stuck page",
    );
    settle(ALPHA);
  });

  test("closing the tab on screen moves its text to the one that takes over", async () => {
    page.type("unsent");
    page.window.eval(`closeTab(${JSON.stringify(ALPHA)})`);
    assert.equal(page.composer(), "unsent", "the text is the operator's");
  });
});
