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
import { ALPHA, BETA, bootPage, waitFor } from "./bootPage.test-helper.js";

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

/** Methods/actions this tab's newest socket has sent (same shape as #770). */
const sent = (page: ReturnType<typeof bootPage>, cwd: string): string[] =>
  page.window.eval(
    `tabs.get(${JSON.stringify(cwd)}).ws.sent.slice()`,
  ) as string[];

const clearSent = (page: ReturnType<typeof bootPage>, cwd: string) =>
  page.window.eval(`tabs.get(${JSON.stringify(cwd)}).ws.sent.length = 0`);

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

  test("a project-mutating slash command reloads the sidebar; others do not (#883)", async () => {
    const page = bootPage({ projects: [] });
    try {
      await waitFor(
        page,
        "both restored sockets",
        () =>
          page.window.eval(
            `[${JSON.stringify(ALPHA)},${JSON.stringify(BETA)}].every(c => tabs.get(c)?.ws?.readyState === 1)`,
          ) === true,
      );
      await tick();
      // The gateway frames the real slash path sends: assistant_chunk, result,
      // submitDone (`gateways/web/src/commands.ts`). `result` resets
      // `queryStartTime`, which is exactly why the pre-guard branch is needed.
      const frames = [
        { type: "stream", data: { type: "assistant_chunk", content: "ok" } },
        {
          type: "stream",
          data: { type: "result", total_tokens: 0, total_cost_usd: 0 },
        },
        { type: "submitDone", data: { success: true } },
      ];
      const submit = async (cmd: string) => {
        clearSent(page, ALPHA);
        page.type(cmd);
        page.window.eval("sendMessage()");
        for (const frame of frames) page.inbound(ALPHA, frame);
        await tick();
        return sent(page, ALPHA);
      };

      for (const cmd of [
        "/projects new /tmp/ws --trust --scope full",
        "/projects prune",
        // Trust mutations change the per-row chips too (#883 review): without
        // the reload the sidebar's trust column would lie until the next one.
        "/trust add /tmp/ws --scope full",
        "/trust revoke /tmp/ws",
      ]) {
        const after = await submit(cmd);
        assert.ok(
          after.includes("projectsList"),
          `a mutation reloads the sidebar: ${cmd} -> ${JSON.stringify(after)}`,
        );
      }

      for (const cmd of [
        "/projects focus other",
        "/trust list",
        "hello there",
      ]) {
        const after = await submit(cmd);
        assert.equal(
          after.includes("projectsList"),
          false,
          `a non-mutation must not reload the sidebar: ${cmd} -> ${JSON.stringify(after)}`,
        );
      }
      assert.deepEqual(page.errors, [], "and nothing threw on the way here");
    } finally {
      page.close();
    }
  });
});
