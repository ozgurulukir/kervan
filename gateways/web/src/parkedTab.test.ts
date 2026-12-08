import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  ALPHA,
  BETA,
  HOME,
  bootPage,
  evalWith,
  waitFor,
} from "./bootPage.test-helper.js";
import { escapeRegExp } from "./regexp.test-helper.js";
import {
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_QUIT,
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
} from "./wsReject.js";

// The #779 fix, exercised against the PAGE rather than against source text. The
// socket in this harness completes its handshake (so `onopen` runs, which is what
// zeroes the retry budget) and is then closed with an application code — the
// exact ordering that made a permanent refusal retry forever. Every claim below
// was previously only a regex over app.js: the persistence filter, the `isActive`
// computation, `armParkedRetry` on activation, and `tab.terminal = false`.
//
// The retry control is a real <button> inside `#status-bar`
// (`reconnectControl.js`, #781), so "armed" means "that button exists" and
// "released" means it is gone.

type Page = ReturnType<typeof bootPage>;

const statusText = (page: Page) => {
  const el = page.window.document.getElementById("status-text");
  assert.ok(el, "#status-text must exist: it is the only announced surface");
  return el.textContent ?? "";
};
/** The armed retry control, or null. */
const retryBtn = (page: Page) =>
  page.window.document.querySelector<HTMLButtonElement>(
    "#status-bar button.status-retry",
  );
/** Fail on a miss, never read `undefined` as a value: an assertion that passes
 * when the tab is gone is not an assertion. */
const tabField = (page: Page, cwd: string, field: string) => {
  const value = evalWith(
    page,
    { cwd, field },
    // A dotted path (`state.queryStartTime`) is walked, not spliced: the field
    // name stays data, so no expression is built from it.
    `(() => {
       if (!tabs.has(ctx.cwd)) return "__MISSING__";
       let out = tabs.get(ctx.cwd);
       for (const key of ctx.field.split(".")) out = out == null ? undefined : out[key];
       return out;
     })()`,
  );
  assert.notEqual(value, "__MISSING__", `no tab for ${cwd}`);
  return value;
};
const persistedCwds = (page: Page) => {
  const raw = page.window.localStorage.getItem("kervan-tabs");
  if (!raw) return [];
  const parsed = JSON.parse(raw) as { tabs?: Array<{ cwd: string }> };
  return (parsed.tabs ?? []).map((t) => t.cwd);
};
const rowText = (page: Page, cwd: string) =>
  evalWith(page, { cwd }, "tabs.get(ctx.cwd).msgEl.textContent") as string;
/** The phone-reachable Retry in the park row itself (#782). */
const rowRetryBtn = (page: Page, cwd: string) =>
  evalWith(
    page,
    { cwd },
    'tabs.get(ctx.cwd).msgEl.querySelector("button.msg-retry")',
  ) as HTMLButtonElement | null;
const tick = (ms = 60) => new Promise((r) => setTimeout(r, ms));
/** Longer than the first backoff window (base 1000 ms × 1.5, ±20% ⇒ 1200-1800). */
const BEYOND_FIRST_RETRY = 2200;

async function ready(page: Page, cwd: string) {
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

      // The park: no timer, no second handshake.
      assert.equal(
        tabField(page, ALPHA, "terminal"),
        CLOSE_WORKSPACE_NOT_ALLOWED,
      );
      assert.equal(tabField(page, ALPHA, "reconnectTimer"), null);
      assert.match(statusText(page), /Workspace not allowed/);
      // The control is a real button with an accessible name, and the reason is a
      // row in THAT tab's own transcript.
      const btn = retryBtn(page);
      assert.ok(btn, "a Retry control must be offered");
      assert.equal(btn.textContent, "Retry");
      assert.match(rowText(page, ALPHA), /will not reconnect on its own/);
      // The row is the operator-facing artefact, so pin its glyph and pin that a
      // healthy deploy never claims a bundle is missing: a doubled `\u26D4`
      // escape shipped green once, because every assertion matched ASCII only
      // (#789 review).
      assert.match(rowText(page, ALPHA), /\u26D4 /);
      assert.doesNotMatch(rowText(page, ALPHA), /reconnectControl\.js/);
      assert.match(rowText(page, ALPHA), new RegExp(escapeRegExp(ALPHA)));
      assert.equal(
        persistedCwds(page).includes(ALPHA),
        false,
        "a parked tab must not be persisted",
      );

      // No handshake past the first retry window. Asserted after the window, not
      // before it: at 120 ms a retrying build is still inside its backoff, so an
      // early `socketCount` says nothing.
      await tick(BEYOND_FIRST_RETRY);
      assert.equal(
        page.socketCount(ALPHA),
        1,
        "a refused tab must not retry (measured past the first backoff)",
      );

      // One click, one attempt — the operator's, not a timer's.
      retryBtn(page)?.click();
      await tick();
      assert.equal(page.socketCount(ALPHA), 2, "the click reconnects once");
      assert.equal(retryBtn(page), null, "the control is spent");
    } finally {
      page.close();
    }
  });

  test("a parked tab keeps one reachable Retry in its transcript row (#782)", async () => {
    // On a phone the sidebar is off-canvas and `visibility:hidden`, so the
    // status-bar button is neither visible nor focusable. The park row is the
    // only surface that is always in the active tab — it must carry a real
    // button wired to the same one-shot control.
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      const rowBtn = rowRetryBtn(page, ALPHA);
      assert.ok(rowBtn, "the park row carries its own Retry button");
      assert.equal(
        rowBtn.tagName,
        "BUTTON",
        "a real button, keyboard reachable",
      );
      assert.equal(rowBtn.textContent, "Retry");
      assert.equal(rowBtn.disabled, false);
      // Exactly one live control per surface: the row and the status bar are
      // the two halves of the same disarm, never two independent bindings.
      assert.ok(retryBtn(page), "the status-bar twin stays for wide layouts");

      // Clicking the row surface spends both and opens exactly one socket.
      rowBtn.click();
      await tick();
      assert.equal(page.socketCount(ALPHA), 2, "one click, one reconnect");
      assert.equal(rowRetryBtn(page, ALPHA), null, "row control is spent");
      assert.equal(retryBtn(page), null, "status control is spent too");
    } finally {
      page.close();
    }
  });

  test("4403 outside-roots reason renders allowed-roots hint without recreate-folder (#937)", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.drop(
        ALPHA,
        CLOSE_WORKSPACE_NOT_ALLOWED,
        WORKSPACE_OUTSIDE_ROOTS_REASON,
      );
      await tick(120);
      assert.doesNotMatch(rowText(page, ALPHA), /recreate/i);
      assert.match(
        rowText(page, ALPHA),
        /KERVAN_WEB_ALLOWED_ROOTS|web\.allowed_roots/,
      );
    } finally {
      page.close();
    }
  });

  test("a background park arms the row button when its tab is activated (#782)", async () => {
    // The common phone flow: the refusal arrives in another tab, then the
    // operator brings the parked tab forward. `activateTab` must find the row
    // written at park time and put the reachable control back into it.
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      await ready(page, BETA);
      page.drop(BETA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      // Background park: the reason row is written, but neither surface is
      // armed — a background tab must not take over another tab's control.
      assert.match(rowText(page, BETA), /will not reconnect on its own/);
      assert.equal(
        retryBtn(page),
        null,
        "no status control for a background tab",
      );
      assert.equal(rowRetryBtn(page, BETA), null, "no row control either");

      evalWith(page, { cwd: BETA }, "activateTab(ctx.cwd)");
      await tick();
      assert.ok(retryBtn(page), "the status control arms on activation");
      const armedRow = rowRetryBtn(page, BETA);
      assert.ok(armedRow, "and so does the row button");
      armedRow?.click();
      await tick();
      assert.equal(page.socketCount(BETA), 2, "one click, one reconnect");
      assert.equal(rowRetryBtn(page, BETA), null);
      assert.equal(retryBtn(page), null);
    } finally {
      page.close();
    }
  });

  test("every terminal code the server can send parks the tab", async () => {
    for (const code of [
      CLOSE_WORKSPACE_NOT_ALLOWED,
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_TRUST_DENIED,
      CLOSE_DAEMON_INCOMPATIBLE,
    ]) {
      const page = bootPage({ autoTail: false });
      try {
        await ready(page, ALPHA);
        page.drop(ALPHA, code);
        await tick(120);
        assert.equal(tabField(page, ALPHA, "terminal"), code, String(code));
        assert.equal(
          tabField(page, ALPHA, "reconnectTimer"),
          null,
          String(code),
        );
        assert.ok(retryBtn(page), `${code} must offer a Retry control`);
        assert.match(rowText(page, ALPHA), /will not reconnect on its own/);
      } finally {
        page.close();
      }
    }
  });

  test("`/quit` parks the tab instead of reconnecting it (#783)", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);

      // The exact pair `src/commands.ts` sends. Before #783 the code alone was
      // read as a transient drop and the tab reconnected ~1 s later, so `/quit`
      // did nothing at all in the web UI.
      page.drop(ALPHA, CLOSE_QUIT, QUIT_REASON);
      await tick(120);

      assert.equal(tabField(page, ALPHA, "terminal"), CLOSE_QUIT);
      assert.equal(tabField(page, ALPHA, "reconnectTimer"), null);
      assert.ok(retryBtn(page), "the operator can open the tab again");
      assert.match(rowText(page, ALPHA), /Tab quit/);

      // Long past the first backoff window: a retry here would be the bug back.
      await tick(BEYOND_FIRST_RETRY);
      assert.equal(page.socketCount(ALPHA), 1, "no reconnect after /quit");
    } finally {
      page.close();
    }
  });

  test("a `/quit` park keeps its label when the tab is activated (#783)", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      await ready(page, BETA);

      // Park in the background: the row is written, the bar is left alone.
      evalWith(page, { cwd: BETA }, "activateTab(ctx.cwd)");
      page.drop(ALPHA, CLOSE_QUIT, QUIT_REASON);
      await tick(120);

      // Bringing it forward arms the control, and the label must still say what
      // happened: a code-only lookup relabels a quit tab "Connection refused".
      evalWith(page, { cwd: ALPHA }, "activateTab(ctx.cwd)");
      await tick();
      assert.ok(retryBtn(page), "the parked tab arms its Retry control");
      assert.match(statusText(page), /Tab quit/);
      assert.doesNotMatch(statusText(page), /Connection refused/);
    } finally {
      page.close();
    }
  });

  test("a bare 1000 is a clean close and still reconnects (#783)", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);

      // No reason: a proxy hanging up or the page being put away. Not a
      // decision by the operator, so the bounded retry stays.
      page.drop(ALPHA, CLOSE_QUIT);
      await waitFor(
        page,
        "a retry socket after a bare 1000",
        () => page.socketCount(ALPHA) >= 2,
        BEYOND_FIRST_RETRY + 2000,
      );
      // `connectTab` un-parks explicitly, so the tab is left ready for a real
      // park later instead of carrying a stale `1000`.
      assert.equal(tabField(page, ALPHA, "terminal"), false);
    } finally {
      page.close();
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
      assert.equal(tabField(page, BETA, "reconnectTimer"), null);
      // The active tab's status line is not taken over by another tab's refusal.
      assert.equal(retryBtn(page), null);
      assert.doesNotMatch(statusText(page), /Workspace not allowed/);
      assert.match(rowText(page, BETA), /will not reconnect on its own/);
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
      evalWith(page, { cwd: BETA }, "activateTab(ctx.cwd)");
      await tick();
      assert.ok(retryBtn(page));

      // Back to a healthy tab: the control goes with it. Leaving it would put a
      // live button under the text "Connected" that spends a refused upgrade per
      // press (#779 review).
      evalWith(page, { cwd: ALPHA }, "activateTab(ctx.cwd)");
      await tick();
      assert.equal(retryBtn(page), null);
      assert.match(statusText(page), /Connected/);
      const before = page.socketCount(BETA);
      page.window.document.querySelector<HTMLElement>("#status-bar")?.click();
      await tick(120);
      assert.equal(page.socketCount(BETA), before, "the bar is inert here");
    } finally {
      page.close();
    }
  });

  test("a background home tab reconnecting does not repaint a parked tab's line", async () => {
    // The `__default__`/`__home__` placeholder is rekeyed to its real session id
    // (#764), so its `onopen` closure no longer compares equal to `activeTab` and
    // the old `|| isDefault || isHome` clause repainted "Connected" for whatever
    // tab was active — over a parked tab's retry control, leaving a live button
    // under the word "Connected" (#779 review, BLOCKING).
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.window.eval("openHome()");
      await ready(page, HOME);
      assert.equal(page.socketCount(HOME), 1);

      evalWith(page, { cwd: ALPHA }, "activateTab(ctx.cwd)");
      // Settle FIRST: `openHome()` activates its own tab when its socket opens, and
      // a late activation legitimately releases the control and repaints — that
      // race made this test fail one run in four (#779 review).
      await waitFor(
        page,
        "the project tab to be active",
        () => page.window.eval("activeTab") === ALPHA,
      );
      await tick();
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);
      assert.ok(retryBtn(page), "the parked tab is offering its way back");
      const parked = statusText(page);

      // The home tab reconnects in the background: its own retry, not ours.
      page.drop(HOME, 1006);
      await waitFor(
        page,
        "the home tab to reconnect",
        () => page.socketCount(HOME) > 1,
        4000,
      );
      await tick(120);

      assert.equal(statusText(page), parked, "the parked line is untouched");
      assert.ok(retryBtn(page), "and so is its control");
    } finally {
      page.close();
    }
  });

  test("a park releases what a dead socket can no longer serve", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      // A trust card is on screen, asking for a decision — the gateway sends
      // `trustCard`, then `trustDenied`, then closes 4404 (src/server.ts).
      page.inbound(ALPHA, {
        type: "trustCard",
        data: { canonical_path: ALPHA, cwd: ALPHA },
      });
      await tick();
      page.inbound(ALPHA, {
        type: "stream",
        data: {
          type: "permission_request",
          tool_use_id: "tu-1",
          tool_name: "Bash",
          input: { command: "ls" },
        },
      });
      await tick();
      const live = page.window.document.querySelectorAll(
        ".trust-dialog button:not([disabled]), .permission-dialog button:not([disabled])",
      );
      assert.ok(
        page.window.document.querySelectorAll(".trust-dialog").length >= 1,
        "the trust card is on screen",
      );
      assert.ok(
        page.window.document.querySelectorAll(".permission-dialog").length >= 1,
        "and the permission card next to it",
      );
      assert.ok(live.length >= 4, "both cards offer their decisions");

      page.drop(ALPHA, CLOSE_TRUST_DENIED);
      await tick(120);
      // Every button in the transcript is disabled: they all need the socket the
      // gateway just closed, and an enabled button that can only no-op is a lie.
      const enabled = page.window.document.querySelectorAll(
        ".trust-dialog button:not([disabled]), .permission-dialog button:not([disabled])",
      );
      assert.equal(enabled.length, 0);
    } finally {
      page.close();
    }
  });

  test("a park during a running turn unmutes the transcript and frees the composer", async () => {
    // A refusal can arrive mid-turn. The turn can no longer stream, but its
    // `aria-busy` muting and its disabled composer outlive the socket — so the
    // row that explains the park would be written into a muted live region and
    // the operator would have nothing to type into after Retry (#779 review).
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      evalWith(
        page,
        { cwd: ALPHA },
        "(() => { const t = tabs.get(ctx.cwd); t.state.queryStartTime = Date.now(); setBusy(true); })()",
      );
      const transcript = evalWith(
        page,
        { cwd: ALPHA },
        'tabs.get(ctx.cwd).msgEl.getAttribute("aria-busy")',
      );
      assert.equal(transcript, "true", "the turn muted the live region");

      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);

      assert.notEqual(
        evalWith(
          page,
          { cwd: ALPHA },
          'tabs.get(ctx.cwd).msgEl.getAttribute("aria-busy")',
        ),
        "true",
      );
      assert.equal(
        page.window.document.querySelector<HTMLTextAreaElement>("#input")
          ?.disabled,
        false,
        "the composer is usable again",
      );
      assert.equal(tabField(page, ALPHA, "state.queryStartTime"), 0);
    } finally {
      page.close();
    }
  });

  test("a submit in a parked tab says why it cannot send", async () => {
    // The composer stays usable after a park, so a swallowed Enter would be a
    // silent no-op — the thing the park exists to stop (#779 review).
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);
      const before =
        page.window.document.querySelectorAll(".tab-messages .msg").length;
      const accepted = page.window.eval(
        `submitPrompt("hello?", null)`,
      ) as boolean;
      assert.equal(accepted, false, "nothing was sent");
      assert.match(
        page.window.document.querySelectorAll(".tab-messages")[0].textContent ??
          "",
        /press Retry/,
      );
      assert.match(statusText(page), /press Retry/);
      assert.ok(
        page.window.document.querySelectorAll(".tab-messages .msg").length >
          before,
        "the operator got a row, not silence",
      );
    } finally {
      page.close();
    }
  });

  test("a Retry click says Connecting, not a stale Connected", async () => {
    // Releasing a control restores the line it found at arm time, which can be a
    // pre-park "Connected". `connectTab` repaints before the handshake so the
    // operator never sees green over a socket that is still opening (#779).
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);
      retryBtn(page)?.click();
      // Synchronous read: the handshake has not completed at this point.
      assert.doesNotMatch(statusText(page), /^Connected/);
      assert.match(statusText(page), /Connecting/);
      await waitFor(
        page,
        "the retry to connect",
        () =>
          evalWith(
            page,
            { cwd: ALPHA },
            "tabs.get(ctx.cwd).ws?.readyState === 1",
          ) === true,
      );
      assert.match(statusText(page), /Connected/);
    } finally {
      page.close();
    }
  });

  test("in a parked tab, a socket-needing action says so and a local one stays quiet", async () => {
    const page = bootPage({ autoTail: false });
    try {
      await ready(page, ALPHA);
      page.drop(ALPHA, CLOSE_WORKSPACE_NOT_ALLOWED);
      await tick(120);
      const transcript = () =>
        page.window.document.querySelectorAll(".tab-messages")[0].textContent ??
        "";

      // A panel RPC paints "Loading…" forever if its frame is dropped, so it has
      // to say why instead (#779 review, cross-surface).
      const before = transcript();
      page.window.eval(`panelRpc("toolHealth")`);
      await tick();
      assert.match(transcript(), /press Retry/);
      assert.notEqual(transcript(), before);

      // `/clear` needs no socket: it must not be explained away as a lost submit.
      const cleared = page.window.eval(
        `submitPrompt("/clear", null)`,
      ) as boolean;
      assert.equal(cleared, false, "the socket guard still refuses it");
      assert.doesNotMatch(transcript(), /Still connecting/);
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
