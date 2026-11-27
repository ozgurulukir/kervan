/**
 * History replay into the tab that asked for it (#736).
 *
 * The bug was invisible to every other kind of test in this repo: `talkTail`
 * replies were rendered only when the receiving tab was the ACTIVE one (every
 * renderer writes through the active transcript), so a restored background tab —
 * connected at boot by the #723 restore, its reply dropped on the floor — kept an
 * empty transcript forever, and selecting it in the sidebar only re-activated a
 * tab whose socket was already open, so no new `init` arrived.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  ALPHA,
  BETA,
  bootPage,
  hasHistoryBlock,
  rows,
  waitFor,
} from "./bootPage.test-helper.js";

describe("history replay lands in the tab that asked (#736)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  test("a restored background tab parks its tail instead of dropping it", async () => {
    await waitFor(page, "the active tab's replay", () => rows(page, ALPHA) > 0);
    // …the background one cannot render (every renderer targets the active
    // transcript), so the payload is parked for `activateTab`.
    assert.equal(rows(page, BETA), 0, "the background tab renders nothing");
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).state.pendingTail ? "parked" : "lost"`,
      ),
      "parked",
    );
  });

  test("selecting that tab in the sidebar writes the parked tail", async () => {
    page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
    await waitFor(
      page,
      "the parked tail to be written",
      () => rows(page, BETA) > 0,
    );
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).state.pendingTail === null`,
      ),
      true,
      "the parked payload is consumed",
    );
  });

  test("coming back to the tab does not replay it again", async () => {
    const landed = rows(page, BETA);
    const asks = page.asks(BETA).length;
    page.window.eval(`openProject({ cwd: ${JSON.stringify(ALPHA)} })`);
    page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(rows(page, BETA), landed, "the transcript did not grow");
    assert.equal(
      page.asks(BETA).length,
      asks,
      "and no second request was sent",
    );
  });

  test("nothing threw while booting the page", () => {
    assert.deepEqual(page.errors, []);
  });
});

describe("a tab whose reply never arrived asks on activation (#736)", () => {
  test("activation asks for the tail, and twin replies render it once", async () => {
    const page = bootPage({ autoTail: false });
    try {
      // Both inits processed (`msgCount` comes from the frame), and no tail replied.
      await waitFor(
        page,
        "two restored tabs to see their init",
        () =>
          page.window.eval(
            `tabs.size === 2 && tabs.get(${JSON.stringify(ALPHA)}).state.msgCount === 4`,
          ) === true,
      );
      const askedAtBoot = page.asks(BETA).length;
      assert.ok(askedAtBoot > 0, "the restored tab asked for its tail at boot");
      // No reply ever came, so nothing is parked. Selecting it must ask again…
      page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
      assert.ok(
        page.asks(BETA).length > askedAtBoot,
        "activation asked for the missing tail",
      );
      // …and two requests are now in flight, the second reply must not be mistaken
      // for an explicit `/history` and appended as a second copy of the same rows.
      page.tail(BETA);
      const landed = rows(page, BETA);
      assert.ok(landed > 0, "the first reply landed");
      page.tail(BETA);
      assert.equal(
        rows(page, BETA),
        landed,
        "the duplicate reply rendered nothing",
      );
      assert.equal(hasHistoryBlock(page, BETA), false, "and no History block");
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });

  test("a fresh init voids the asks the previous connection never answered", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await waitFor(
        page,
        "two restored tabs to see their init",
        () =>
          page.window.eval(
            `tabs.get(${JSON.stringify(ALPHA)}).state.msgCount === 4`,
          ) === true,
      );
      // Two unanswered asks: the init's and the one activation added.
      page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
      const queued = () =>
        page.window.eval(
          `tabs.get(${JSON.stringify(BETA)}).state.tailQueue.length`,
        ) as number;
      assert.equal(queued(), 2, "both asks are outstanding");

      // The socket resubscribes: the old requests are gone with it, so only the new
      // init's ask remains. A survivor would make the NEXT reply - an explicit
      // /history - look `auto`, and an `auto` reply into a populated tab is dropped.
      page.reconnect(BETA);
      assert.equal(queued(), 1, "the reconnect dropped the orphaned purposes");

      page.tail(BETA);
      const landed = rows(page, BETA);
      assert.ok(landed > 0, "the post-reconnect reply replayed");
      // With the queue drained, the next reply is an explicit one: it appends the
      // inline block as its own row, on top of the replayed messages.
      page.tail(BETA);
      assert.equal(rows(page, BETA), landed + 1, "one block row was appended");
      assert.equal(
        page.window.eval(
          `tabs.get(${JSON.stringify(BETA)}).msgEl.textContent.includes("\u{1F4DC} History (4/4)")`,
        ),
        true,
        "and it is the History block for this tail",
      );
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });
});
