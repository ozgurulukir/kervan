/**
 * The prompt a refused submit must not eat (#741).
 *
 * These boot the real page and read the one composer every tab shares. Two bugs
 * this file exists for both survived a source-text suite: `mergeComposer` was
 * destructured off the factory's *result* while the module published it as a
 * static, so the restore threw `TypeError` on every page; and `activateTab`
 * restored a tab's draft unconditionally while parking only when the tab
 * actually changed, so clicking the tab already open wiped what was typed.
 *
 * The draft lifecycle is covered from the other side too: a prompt that was SENT,
 * or deliberately deleted, must not come back on the next tab round-trip. That
 * needs the composer's emptiness to be a draft like any other.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  ALPHA,
  BETA,
  bootPage,
  evalWith,
  waitFor,
} from "./bootPage.test-helper.js";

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
  evalWith(
    page,
    { cwd },
    `(() => { const s = tabs.get(ctx.cwd).state; return ${expr}; })()`,
  );

const open = (page: ReturnType<typeof bootPage>, cwd: string) =>
  evalWith(page, { cwd }, "(() => openProject({ cwd: ctx.cwd }))()");

describe("a refused prompt comes back to the composer (#741)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  /** One submit that the daemon refuses, in the tab on screen. */
  function refuse(prompt: string, draft = "") {
    page.type(prompt);
    page.window.eval(`sendMessage()`);
    page.type(draft);
    page.deliver(ALPHA, busyRefusal());
  }

  /** The turn's terminal, so the next scenario starts from an idle tab. */
  const settle = () => page.deliver(ALPHA, resultFrame);

  test("the prompt is restored, and the tab is left usable", async () => {
    await waitFor(
      page,
      "the first tab's socket",
      () =>
        evalWith(
          page,
          { cwd: ALPHA },
          "tabs.get(ctx.cwd)?.ws?.readyState === 1",
        ) === true,
    );
    refuse("deploy the fix");
    assert.equal(page.composer(), "deploy the fix", "the prompt is back");
    assert.equal(
      state(page, ALPHA, "s.queryStartTime > 0"),
      true,
      "a -32001 IS proof of a live turn: the tab goes busy instead of arguing",
    );
    assert.match(notice(page), /already running/);
    settle();
  });

  test("text typed after the refusal stays first, the prompt below it", async () => {
    refuse("deploy the fix", "and the tests");
    assert.equal(
      page.composer(),
      "and the tests\n\ndeploy the fix",
      "the draft is not destroyed to restore the refusal",
    );
    settle();
  });

  test("a prompt that was sent does not come back on a tab round-trip", async () => {
    // The draft is what the tab holds NOW. Keeping an old non-empty one after
    // the composer emptied resurrected a prompt the daemon already accepted, and
    // one Enter sent it twice.
    page.type("sent once");
    page.window.eval(`sendMessage()`);
    settle();
    open(page, BETA);
    open(page, ALPHA);
    assert.equal(page.composer(), "");
  });

  test("a deliberately emptied composer stays empty", async () => {
    page.type("keep me");
    open(page, BETA);
    open(page, ALPHA);
    assert.equal(page.composer(), "keep me");
    page.type("");
    open(page, BETA);
    open(page, ALPHA);
    assert.equal(page.composer(), "", "an emptied box is not a lost draft");
  });

  test("clicking the tab that is already open keeps what was typed", async () => {
    // `activateTab` is re-entrant onto the current tab (a tab click, the active
    // project in the sidebar, openHome). It must not restore the tab's own draft
    // over a live edit.
    page.type("one");
    open(page, BETA);
    open(page, ALPHA);
    page.type("one edited");
    open(page, ALPHA);
    assert.equal(page.composer(), "one edited");
  });

  test("each tab keeps its own draft", async () => {
    open(page, BETA);
    assert.equal(page.composer(), "", "a tab that holds nothing shows nothing");
    page.type("beta work");
    // A programmatic `value` fires no `input` event, so the box has to be
    // re-fitted on the way in or a multi-line draft keeps the old height.
    page.window.eval('document.getElementById("input").style.height = ""');
    open(page, ALPHA);
    assert.equal(page.composer(), "one edited", "alpha's draft is back");
    assert.notEqual(
      page.window.eval('document.getElementById("input").style.height'),
      "",
      "the composer was re-fitted",
    );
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
      "alpha prompt",
      "activation hands it back below the (empty) draft it is joining",
    );
    settle();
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
    settle();
  });

  test("closing the tab on screen merges its text into the next one's draft", async () => {
    page.type("unsent alpha");
    evalWith(page, { cwd: ALPHA }, "closeTab(ctx.cwd)");
    assert.equal(
      page.composer(),
      "beta work\n\nunsent alpha",
      "the successor's own draft survives, with the unsent text below it",
    );
  });
  test("closing the tab on screen does not duplicate text both already hold", async () => {
    // Merging blindly turned one draft into two copies of the same line.
    page.type("same words");
    open(page, BETA);
    page.type("same words");
    open(page, ALPHA);
    page.type("same words");
    evalWith(page, { cwd: ALPHA }, "closeTab(ctx.cwd)");
    assert.equal(page.composer(), "same words");
  });
});
