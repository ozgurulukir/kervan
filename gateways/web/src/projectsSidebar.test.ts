/**
 * The projects sidebar on the real page (#788).
 *
 * `projectsPanel.test.ts` covers the module against a stand-in DOM. This is the
 * other half of the same claim: that `app.js` actually feeds it `projectsList`'s
 * reply. Before #788 the row for a deleted workspace was indistinguishable from a
 * live one, and clicking it created a tab the gateway could only refuse — so the
 * page is booted with exactly that list and the row is clicked.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { bootPage, waitFor } from "./bootPage.test-helper.js";

const LIVE = "/projects/live";
const GONE = "/projects/gone";
/** The two tabs the harness restores on boot. */
const RESTORED = 2;

const rows = (page: ReturnType<typeof bootPage>) => [
  ...page.window.document.querySelectorAll<HTMLElement>(
    "#project-list .project-item",
  ),
];

const rowFor = (page: ReturnType<typeof bootPage>, cwd: string) =>
  page.window.document.querySelector<HTMLElement>(
    `#project-list [data-cwd="${cwd}"]`,
  );

const tick = (ms = 60) => new Promise((r) => setTimeout(r, ms));

describe("projects sidebar on the real page (#788)", () => {
  test("a workspace the daemon cannot open is listed, labelled, and opens nothing", async () => {
    const page = bootPage({
      projects: [
        { id: "live-1", cwd: LIVE, description: "Live one", exists: true },
        { id: "gone-1", cwd: GONE, description: "Gone one", exists: false },
      ],
    });
    try {
      // Home HQ is pinned first, then the registry's two rows — exactly three: a
      // registry entry rendered twice would be a second claim on one workspace.
      await waitFor(page, "the project rows", () => rows(page).length >= 3);
      assert.equal(rows(page).length, 3);

      const gone = rowFor(page, GONE);
      assert.ok(
        gone,
        "the dead entry is still listed — it names the workspace",
      );
      assert.match(gone.className, /is-unopenable/);
      assert.equal(gone.getAttribute("aria-disabled"), "true");
      assert.match(gone.textContent ?? "", /not openable/);
      assert.match(
        gone.title,
        /\/projects\/gone/,
        "and says which path is gone",
      );

      const before = page.window.eval("tabs.size");
      assert.equal(before, RESTORED, "the two restored tabs");
      gone.click();
      await tick();
      assert.equal(
        page.window.eval("tabs.size"),
        before,
        "a dead row must not create a tab",
      );

      // The live one still works — the fix is not "stop rendering the sidebar".
      const live = rowFor(page, LIVE);
      assert.ok(live);
      assert.equal(live.className.includes("is-unopenable"), false);
      live.click();
      await waitFor(
        page,
        "a tab for the live project",
        () => page.window.eval("tabs.size") === RESTORED + 1,
      );
      assert.deepEqual(page.errors, [], "and nothing threw on the way here");
    } finally {
      page.close();
    }
  });
});
