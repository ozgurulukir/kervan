/**
 * The graph bundle is wired through injected dependencies (#770).
 *
 * The extracted IIFE reads the mutable `activeTab` and `handleTabMessage` through
 * getters/setters. Passing the tab OBJECT where the old code used the cwd STRING
 * silently disables every event handler — no source-guard test notices that, so
 * this boots the page and asserts the RPCs actually go out.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import { ALPHA, BETA, bootPage, waitFor } from "./bootPage.test-helper.js";

const sent = (page: ReturnType<typeof bootPage>, cwd: string): string[] =>
  page.window.eval(
    `tabs.get(${JSON.stringify(cwd)}).ws.sent.slice()`,
  ) as string[];

const clearSent = (page: ReturnType<typeof bootPage>, cwd: string) =>
  page.window.eval(`tabs.get(${JSON.stringify(cwd)}).ws.sent.length = 0`);

describe("graphVisualizer dependency wiring (#770)", () => {
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  test("a catalog event on the active tab issues exactly one RPC pair", async () => {
    await waitFor(
      page,
      "both restored sockets",
      () =>
        page.window.eval(
          `[${JSON.stringify(ALPHA)},${JSON.stringify(BETA)}].every(c => tabs.get(c)?.ws?.readyState === 1)`,
        ) === true,
    );
    page.window.eval(`
      document.getElementById("graph-urn-input").value = "urn:test";
      document.getElementById("btn-graph-fetch").click();
    `);
    const fetchCalls = sent(page, ALPHA).filter(
      (m) => m === "catalogWhy" || m === "catalogHistory",
    );
    assert.equal(fetchCalls.length, 2, "the fetch button reached the module");

    clearSent(page, ALPHA);
    page.deliver(ALPHA, { type: "catalogEvent", data: {} });
    const afterActive = sent(page, ALPHA).filter(
      (m) => m === "catalogWhy" || m === "catalogHistory",
    );
    assert.equal(
      afterActive.length,
      2,
      "the active tab's catalogEvent still refreshes the graph",
    );

    clearSent(page, ALPHA);
    page.deliver(BETA, { type: "catalogEvent", data: {} });
    assert.deepEqual(
      sent(page, ALPHA).filter(
        (m) => m === "catalogWhy" || m === "catalogHistory",
      ),
      [],
      "a background tab's fan-out copy must not issue duplicate RPCs",
    );
  });

  // (#1099) teamList handling: prefer the live run over list order
  // (the daemon already sorts live-first; the panel must not regress
  // to teams[0] when a running entry exists anywhere in the list).
  test("teamList prefers the running entry, falls back to the first, then to none", async () => {
    await waitFor(
      page,
      "both restored sockets",
      () =>
        page.window.eval(
          `[${JSON.stringify(ALPHA)},${JSON.stringify(BETA)}].every(c => tabs.get(c)?.ws?.readyState === 1)`,
        ) === true,
    );
    const badge = (): { text: string; cls: string } =>
      page.window.eval(
        `(() => { const b = document.getElementById("graph-team-status-badge"); return { text: b.textContent, cls: b.className }; })()`,
      ) as { text: string; cls: string };
    const team = (id: string, status: string) => ({
      id,
      status,
      agents: [{ id: "a1", status }],
    });

    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "teamList",
      data: {
        teams: [team("newer-done", "completed"), team("older-live", "running")],
      },
    });
    assert.equal(badge().text, "running");
    assert.equal(badge().cls, "graph-badge active");

    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "teamList",
      data: { teams: [team("newest", "completed"), team("older", "failed")] },
    });
    assert.equal(badge().text, "completed");
    assert.equal(badge().cls, "graph-badge");

    page.deliver(ALPHA, {
      type: "rpcResult",
      method: "teamList",
      data: { teams: [] },
    });
    assert.equal(badge().text, "No teams", "an empty list reads as no teams");
  });
});
