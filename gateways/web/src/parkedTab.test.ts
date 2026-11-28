import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { ALPHA, BETA, bootPage, waitFor } from "./bootPage.test-helper.js";
import {
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
} from "./wsReject.js";

// The #779 fix, exercised against the PAGE rather than against source text. The
// socket in this harness completes its handshake (so `onopen` runs, which is what
// zeroes the retry budget) and is then closed with an application code — the
// exact ordering that made a permanent refusal retry forever. Every claim below
// was previously only a regex over app.js: the persistence filter, the `isActive`
// computation, `armParkedRetry` on activation, and `tab.terminal = false`.

const statusText = (page: ReturnType<typeof bootPage>) =>
  page.window.document.getElementById("status-text")?.textContent ?? "";
const barClass = (page: ReturnType<typeof bootPage>) =>
  page.window.document.getElementById("status-bar")?.className ?? "";
const tabField = (
  page: ReturnType<typeof bootPage>,
  cwd: string,
  field: string,
) => page.window.eval(`tabs.get(${JSON.stringify(cwd)})?.${field} ?? null`);
const persistedCwds = (page: ReturnType<typeof bootPage>) => {
  const raw = page.window.localStorage.getItem("kervan-tabs");
  if (!raw) return [];
  const parsed = JSON.parse(raw) as { tabs?: Array<{ cwd: string }> };
  return (parsed.tabs ?? []).map((t) => t.cwd);
};
const tick = (ms = 60) => new Promise((r) => setTimeout(r, ms));

async function ready(page: ReturnType<typeof bootPage>, cwd: string) {
  await waitFor(page, `${cwd} socket`, () => page.socketCount(cwd) > 0);
  await tick();
}

describe("a refused workspace parks its tab (#779, real page)", () => {
  test("no retry is scheduled, and the operator gets a way back", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      assert.equal(page.socketCount(ALPHA), 1);

      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      // The park: no timer, no second handshake. Before the fix this tab
      // re-opened a socket at base delay forever.
      assert.equal(
        tabField(page, ALPHA, "terminal"),
        CLOSE_WORKSPACE_NOT_ALLOWED,
      );
      assert.equal(tabField(page, ALPHA, "reconnectTimer"), null);
      assert.equal(page.socketCount(ALPHA), 1, "a refused tab must not retry");
      assert.match(statusText(page), /Workspace not allowed/);
      assert.match(barClass(page), /status-retry/);
      // The reason is a row in THAT tab's own transcript.
      const rowText = page.window.eval(
        `tabs.get(${JSON.stringify(ALPHA)}).msgEl.textContent`,
      ) as string;
      assert.match(rowText, /will not reconnect on its own/);
      assert.match(rowText, new RegExp(ALPHA.replace(/\//g, "\\/")));
      // And it is out of storage, so a reload cannot restore the storm.
      assert.equal(
        persistedCwds(page).includes(ALPHA),
        false,
        "a parked tab must not be persisted",
      );

      // One click, one attempt — the operator's, not a timer's.
      page.window.document.getElementById("status-bar")?.click();
      await tick();
      assert.equal(tabField(page, ALPHA, "terminal"), false);
      assert.equal(page.socketCount(ALPHA), 2, "the click reconnects once");
    } finally {
      page.close();
    }
  });

  test("every terminal code the server sends parks, not just the workspace one", async () => {
    for (const code of [CLOSE_TRUST_DENIED, CLOSE_DAEMON_INCOMPATIBLE]) {
      const page = bootPage({ autoTail: false });
      try {
        await ready(page, ALPHA);
        page.drop(ALPHA, code);
        await tick(120);
        assert.equal(tabField(page, ALPHA, "terminal"), code, String(code));
        assert.equal(page.socketCount(ALPHA), 1, `${code} must not retry`);
        assert.match(barClass(page), /status-retry/, String(code));
      } finally {
        page.close();
      }
    }
  });

  test("a background refusal records its reason without touching the status bar", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      await ready(page, BETA);
      assert.equal(page.window.eval("activeTab"), ALPHA);

      page.drop(BETA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      assert.equal(
        tabField(page, BETA, "terminal"),
        CLOSE_WORKSPACE_NOT_ALLOWED,
      );
      assert.equal(page.socketCount(BETA), 1, "no retry for a background tab");
      // The active tab's status line is not taken over by another tab's refusal.
      assert.doesNotMatch(barClass(page), /status-retry/);
      assert.doesNotMatch(statusText(page), /Workspace not allowed/);
      const rowText = page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).msgEl.textContent`,
      ) as string;
      assert.match(rowText, /will not reconnect on its own/);
    } finally {
      page.close();
    }
  });

  test("switching to a healthy tab takes the parked control off the bar", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      await ready(page, BETA);
      page.drop(BETA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      // Bring the parked tab forward: it arms.
      page.window.eval(`activateTab(${JSON.stringify(BETA)})`);
      await tick();
      assert.match(barClass(page), /status-retry/);

      // Back to a healthy tab: the control must go with it. Leaving it would put
      // a live `role=button` under the text "Connected" that spends a refused
      // upgrade per press (#779 review).
      page.window.eval(`activateTab(${JSON.stringify(ALPHA)})`);
      await tick();
      assert.doesNotMatch(barClass(page), /status-retry/);
      const before = page.socketCount(BETA);
      page.window.document.getElementById("status-bar")?.click();
      await tick(120);
      assert.equal(page.socketCount(BETA), before, "the bar is inert here");
    } finally {
      page.close();
    }
  });

  test("a transient drop still retries on its own", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      // 1006 = abnormal closure: the daemon restarting, which the bounded
      // backoff exists for. It must NOT park.
      page.drop(ALPHA, 1006);
      await waitFor(page, "a retry", () => page.socketCount(ALPHA) > 1, 4000);
      assert.equal(tabField(page, ALPHA, "terminal"), false);
    } finally {
      page.close();
    }
  });
});
