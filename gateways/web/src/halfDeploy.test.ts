/**
 * A half-deploy boots and says what is missing (#739).
 *
 * `index.html` loads its sibling bundles before `app.js`, and `app.js` reads five
 * of them at top level. Before this, a deploy that landed `app.js` without (or
 * before) one of those files threw on the first read, so every statement below it —
 * the listeners, the tab restore, `connectTab` itself — never ran: the page showed
 * its shell and never booted. The only symptom the operator saw was a console error
 * they were not looking at.
 *
 * These boot the real page with one file withheld at a time and assert what the
 * operator gets instead: a socket, a transcript, and that file named in it.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { ALPHA, bootPage, rows, waitFor } from "./bootPage.test-helper.js";

const MODULES = [
  "tabHistory.js",
  "turnState.js",
  "toolCards.js",
  "diffPanel.js",
  "attachments.js",
  "panels.js",
  "graphVisualizer.js",
  "livePanel.js",
  "mailboxPanel.js",
  "projectsTrust.js",
  "projectsPanel.js",
  "slashMenu.js",
];

/**
 * Does the page SAY it? Read the transcript and the status line only — `body` also
 * contains the inline `<script>` text and the withheld-file comment, so matching the
 * whole body would pass on the harness's own markup.
 */
const says = (page: ReturnType<typeof bootPage>, text: string) =>
  page.window.eval(
    `(document.getElementById("status-text")?.textContent || "").includes(${JSON.stringify(text)}) || ` +
      `[...document.querySelectorAll(".tab-messages")].some((el) => el.textContent.includes(${JSON.stringify(text)}))`,
  ) as boolean;

for (const file of MODULES) {
  describe(`half-deploy: ${file} did not land (#739)`, () => {
    test("the page boots, connects, and names the file", async () => {
      const page = bootPage({ without: [file] });
      try {
        // The whole point: booting reached `connectTab`, so a socket exists.
        await waitFor(
          page,
          "a socket for the restored tab",
          () =>
            page.window.eval(
              `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
            ) === true,
        );
        // …and the operator is told which file is missing, in the transcript.
        await waitFor(page, `${file} to be named`, () => says(page, file));
        assert.equal(
          says(page, "reload"),
          true,
          "and told what to do about it",
        );
        assert.ok(rows(page, ALPHA) >= 1, "the transcript exists");
        assert.deepEqual(page.errors, [], "and nothing threw on the way here");
      } finally {
        page.close();
      }
    });
  });
}

describe("half-deploy: a refusal bundle did not land (#779)", () => {
  test("refusals degrade announced, and the page keeps its reconnect policy", async () => {
    // `closeCodes.js` is not a `moduleGuard` module: `reconnect.js` needs it at
    // eval time. Throwing there deleted the whole policy — parking, retrying,
    // `reviveIfDead` — and left a page reading "Connected" over a dead socket
    // with only the console as a witness (#779 review, BLOCKING).
    const page = bootPage({ without: ["closeCodes.js"] });
    try {
      await waitFor(
        page,
        "a socket for the restored tab",
        () =>
          page.window.eval(
            `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
          ) === true,
      );
      assert.deepEqual(page.errors, [], "nothing threw on the way here");
      assert.equal(
        page.window.eval("typeof window.KervanReconnect"),
        "object",
        "the reconnect policy still exists",
      );

      // A close now parks with a row that names the missing bundle and the fix.
      page.drop(ALPHA, 4403);
      await waitFor(page, "the bundle to be named", () =>
        says(page, "closeCodes.js"),
      );
      assert.equal(says(page, "reload"), true, "and says what to do about it");
      assert.equal(
        page.window.eval(
          `tabs.get(${JSON.stringify(ALPHA)}).terminal === false ? "not parked" : "parked"`,
        ),
        "parked",
      );
      // The safe direction: no retry was scheduled for a close it cannot classify.
      assert.equal(
        page.window.eval(`tabs.get(${JSON.stringify(ALPHA)}).reconnectTimer`),
        null,
      );
    } finally {
      page.close();
    }
  });
});

describe("half-deploy: the retry control did not land (#781)", () => {
  test("the park still parks, names the bundle, and says what to do", async () => {
    // `reconnectControl.js` is not a `moduleGuard` module either: `reconnect.js`
    // reads it at eval time, and it is the only surface a parked tab can be
    // retried from. Losing it must cost the return path, not the policy.
    const page = bootPage({ without: ["reconnectControl.js"] });
    try {
      await waitFor(
        page,
        "a socket for the restored tab",
        () =>
          page.window.eval(
            `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
          ) === true,
      );
      assert.equal(
        page.window.eval("typeof window.KervanReconnect"),
        "object",
        "the reconnect policy still exists",
      );
      assert.equal(
        page.window.eval("typeof window.KervanReconnectControl"),
        "undefined",
        "the control really is absent",
      );

      page.drop(ALPHA, 4403);
      await waitFor(page, "the bundle to be named", () =>
        says(page, "reconnectControl.js"),
      );
      assert.equal(says(page, "reload"), true, "and says what to do about it");
      // Nothing can be armed, so the status line carries the fallback repaint
      // and the tab is parked rather than retried.
      assert.equal(says(page, "not reconnecting"), true);
      assert.equal(
        page.window.eval(
          `tabs.get(${JSON.stringify(ALPHA)}).terminal === false ? "not parked" : "parked"`,
        ),
        "parked",
      );
      assert.deepEqual(page.errors, [], "and nothing threw on the way here");
    } finally {
      page.close();
    }
  });
});

describe("half-deploy: guard AND a module missing (#739)", () => {
  test("the page does not boot - the pre-#739 behaviour, documented not fixed", async () => {
    // No guard can guard itself. If both files are missing the page is back to where
    // #739 started, and this test says so out loud: it fails the day someone makes
    // the guard self-sufficient, and that someone should delete it.
    const page = bootPage({ without: ["moduleGuard.js", "panels.js"] });
    try {
      await new Promise((r) => setTimeout(r, 300));
      // Whether a socket exists depends on where the failing read sits relative to
      // `init()`, so the stable signal is the uncaught TypeError itself.
      assert.equal(page.errors.length >= 1, true, "the page threw");
      assert.match(
        page.errors[0],
        /Cannot destructure property/,
        "on an unguarded factory read",
      );
    } finally {
      page.close();
    }
  });
});

describe("half-deploy: the guard itself did not land (#739)", () => {
  test("the page still boots, on the pre-#739 path", async () => {
    const page = bootPage({ without: ["moduleGuard.js"] });
    try {
      // Every other module is present, so `app.js` falls back to calling the
      // factories directly and the page is fully functional.
      await waitFor(
        page,
        "a socket for the restored tab",
        () =>
          page.window.eval(
            `tabs.get(${JSON.stringify(ALPHA)})?.ws?.readyState === 1`,
          ) === true,
      );
      // The guard is not on the page, so `app.js` took its fallback and called the
      // factory directly — the modules it can see are the real ones.
      assert.equal(
        page.window.eval("typeof window.KervanModuleGuard"),
        "undefined",
        "the guard really is absent",
      );
      assert.equal(
        page.window.eval(`typeof tabs.get(${JSON.stringify(ALPHA)})?.ws?.send`),
        "function",
        "and the tab is live",
      );
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });
});
