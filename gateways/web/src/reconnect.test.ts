import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "fs";
import * as path from "path";
import * as vm from "vm";
import { fileURLToPath } from "url";
import * as wsRejectModule from "./wsReject.js";
import {
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_QUIT,
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_MISSING_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
  WORKSPACE_TRUST_CARD_REASON,
} from "./wsReject.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

function loadReconnect(
  opts: {
    href?: string;
    promptReturn?: string | null | (() => string | null);
    withStatusBar?: boolean;
    fetchStatus?: number | null;
    /** Boot without `reconnectControl.js`, for the half-deploy path (#781). */
    withoutControl?: boolean;
  } = {},
) {
  const assigned: string[] = [];
  const replaced: string[] = [];
  let storageTouches = 0;
  let probeCalls = 0;

  const location = {
    href: opts.href ?? "http://127.0.0.1:4200/?token=sekrit&tab=1#top",
    assign(url: string) {
      assigned.push(url);
    },
  };
  const history = {
    replaceState(_state: unknown, _title: string, url: string) {
      replaced.push(url);
    },
  };
  const sessionStorage = {
    getItem() {
      storageTouches += 1;
      return null;
    },
    setItem() {
      storageTouches += 1;
    },
    removeItem() {
      storageTouches += 1;
    },
  };

  const listeners = new Map<string, Set<(evt?: unknown) => void>>();
  const windowListeners = new Map<string, Set<(evt?: unknown) => void>>();
  const attrs = new Map<string, string>();
  const classes = new Set<string>();
  const statusText = { textContent: "", className: "" };
  // The retry control is a real <button> appended to the bar (a `role=button` on
  // the bar itself would make the `role=status` live region inside it
  // presentational). This stub is all the page needs from one.
  type StubEl = {
    tagName: string;
    className: string;
    textContent: string;
    click(): void;
    remove(): void;
  };
  const barChildren: StubEl[] = [];
  const makeEl = (tagName: string): StubEl => {
    const handlers: ((evt?: unknown) => void)[] = [];
    const el = {
      tagName,
      className: "",
      textContent: "",
      click() {
        for (const fn of [...handlers]) fn({});
      },
      remove() {
        const i = barChildren.indexOf(el);
        if (i >= 0) barChildren.splice(i, 1);
      },
      addEventListener(type: string, fn: (evt?: unknown) => void) {
        if (type === "click") handlers.push(fn);
      },
    };
    return el as unknown as StubEl;
  };

  const statusBar = {
    appendChild(el: StubEl) {
      barChildren.push(el);
    },
    classList: {
      add(c: string) {
        classes.add(c);
      },
      remove(c: string) {
        classes.delete(c);
      },
      contains(c: string) {
        return classes.has(c);
      },
    },
    setAttribute(k: string, v: string) {
      attrs.set(k, v);
    },
    removeAttribute(k: string) {
      attrs.delete(k);
    },
    getAttribute(k: string) {
      return attrs.get(k) ?? null;
    },
    addEventListener(type: string, fn: (evt?: unknown) => void) {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener(type: string, fn: (evt?: unknown) => void) {
      listeners.get(type)?.delete(fn);
    },
    click() {
      for (const fn of [...(listeners.get("click") ?? [])]) fn({});
    },
  };

  const sandbox: Record<string, unknown> = {
    URL,
    URLSearchParams,
    document: {
      createElement: (tag: string) => makeEl(tag),
      getElementById: (id: string) => {
        if (!opts.withStatusBar) return null;
        if (id === "status-bar") return statusBar;
        if (id === "status-text") return statusText;
        return null;
      },
    },
    location,
    history,
    sessionStorage,
    prompt: () =>
      typeof opts.promptReturn === "function"
        ? opts.promptReturn()
        : (opts.promptReturn ?? null),
    fetch: (url: string) => {
      probeCalls += 1;
      assert.equal(url, "/api/auth");
      return Promise.resolve({
        status: opts.fetchStatus === undefined ? 200 : opts.fetchStatus,
      });
    },
    addEventListener: (type: string, fn: (evt?: unknown) => void) => {
      let set = windowListeners.get(type);
      if (!set) {
        set = new Set();
        windowListeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener: (type: string, fn: (evt?: unknown) => void) => {
      windowListeners.get(type)?.delete(fn);
    },
    dispatchEvent: (evt: { type: string; detail?: unknown }) => {
      for (const fn of [...(windowListeners.get(evt.type) ?? [])]) fn(evt);
      return true;
    },
  };
  sandbox.window = sandbox;

  // Four bundles, one page, in index.html order: entryAuth.js owns the session
  // secret, closeCodes.js which close codes are terminal, reconnectControl.js
  // the retry control's DOM protocol, reconnect.js the state machine (#779/#781
  // splits — one responsibility each, each under the file cap).
  const bundles = ["entryAuth.js", "closeCodes.js", "reconnect.js"];
  if (!opts.withoutControl) bundles.splice(2, 0, "reconnectControl.js");
  for (const file of bundles) {
    const src = fs.readFileSync(path.join(publicDir, file), "utf-8");
    vm.runInNewContext(src, sandbox, { filename: file });
  }

  return {
    ea: sandbox.KervanEntryAuth as {
      stripTokenFromAddressBar: (loc?: unknown, hist?: unknown) => boolean;
      promptAndReauthenticate: (loc?: unknown) => boolean;
    },
    // `reason` is the second half of the pair for `/quit`: a bare 1000 is a
    // clean close, a 1000 that says why it closed is a decision (#783).
    cc: sandbox.KervanCloseCodes as {
      classifyClose: (code: number, reason?: string) => string;
      labelFor: (code: number, reason?: string) => string;
      hintFor: (code: number, reason?: string) => string;
    },
    rc: sandbox.KervanReconnect as {
      armParkedRetry: (
        tab: Record<string, unknown>,
        opts: { onRetry: () => void; cwd?: string },
      ) => boolean;
      handleClose: (
        tab: Record<string, unknown>,
        evt: { code?: number; reason?: string } | undefined,
        opts: Record<string, unknown>,
      ) => Promise<{ delayMs: number } | null>;
      reviveIfDead: (
        tab: Record<string, unknown>,
        cwd: string,
        connectTab: (cwd: string) => void,
      ) => boolean;
      MAX_RECONNECT_ATTEMPTS: number;
    },
    // `#781`: the control is its own bundle with its own state, so the tests can
    // arm one directly instead of reaching through the policy to do it.
    ctl: sandbox.KervanReconnectControl as {
      offer: (
        onRetry: () => void,
        statusText?: string,
        cwd?: string,
      ) => (() => void) | null;
      release: () => void;
    },
    assigned,
    replaced,
    statusBar,
    statusText,
    /** The armed retry control, or null when nothing is offering a retry. */
    retry: () => barChildren.find((el) => el.tagName === "button") ?? null,
    /** Press it, as the operator would. */
    clickRetry: () =>
      barChildren.find((el) => el.tagName === "button")?.click(),
    listenerCount: (type: string) => listeners.get(type)?.size ?? 0,
    get storageTouches() {
      return storageTouches;
    },
    get probeCalls() {
      return probeCalls;
    },
    windowListenerCount: (type: string) => windowListeners.get(type)?.size ?? 0,
    dispatchWindow: (evt: { type: string; detail?: unknown }) => {
      for (const fn of [...(windowListeners.get(evt.type) ?? [])]) fn(evt);
    },
  };
}

describe("public/reconnect.js cookie-only client hygiene (#733)", () => {
  test("stripTokenFromAddressBar drops ?token= without touching sessionStorage", () => {
    const env = loadReconnect();
    assert.equal(env.ea.stripTokenFromAddressBar(), true);
    assert.deepEqual(env.replaced, ["/?tab=1#top"]);
    assert.equal(env.storageTouches, 0);
  });

  test("promptAndReauthenticate navigates to /?token=<entered> without touching sessionStorage", () => {
    const env = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: "  fresh-token-123  ",
    });
    assert.equal(env.ea.promptAndReauthenticate(), true);
    assert.deepEqual(env.assigned, ["/?token=fresh-token-123"]);
    assert.equal(env.storageTouches, 0);
  });

  test("promptAndReauthenticate is a no-op when cancelled or blank", () => {
    const cancelled = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: null,
    });
    assert.equal(cancelled.ea.promptAndReauthenticate(), false);
    assert.deepEqual(cancelled.assigned, []);

    const blank = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: "   ",
    });
    assert.equal(blank.ea.promptAndReauthenticate(), false);
    assert.deepEqual(blank.assigned, []);
  });

  test("app.js never reads/writes sessionStorage or puts token in the WS URL", () => {
    const app = fs.readFileSync(path.join(publicDir, "app.js"), "utf-8");
    const ea = fs.readFileSync(path.join(publicDir, "entryAuth.js"), "utf-8");
    const rc = fs.readFileSync(path.join(publicDir, "reconnect.js"), "utf-8");
    assert.doesNotMatch(app, /\bsessionStorage\b/);
    assert.doesNotMatch(ea, /\bsessionStorage\b/);
    assert.doesNotMatch(rc, /\bsessionStorage\b/);
    // The page must actually load the bundle that owns the secret.
    const html = fs.readFileSync(path.join(publicDir, "index.html"), "utf-8");
    assert.match(html, /<script src="entryAuth\.js"><\/script>/);
    assert.ok(
      html.indexOf('src="entryAuth.js"') > 0 &&
        html.indexOf('src="entryAuth.js"') < html.indexOf('src="app.js"'),
      "entryAuth.js must load before app.js reads it",
    );
    assert.doesNotMatch(app, /wsParams\.set\(\s*["']token["']/);
  });

  test("the retry control re-arms auth when the prompt is cancelled", () => {
    const responses: Array<string | null> = [null, "   ", "fresh-token"];
    const env = loadReconnect({
      href: "http://127.0.0.1:4200/",
      withStatusBar: true,
      promptReturn: () => responses.shift() ?? null,
    });
    const armAuthRetry = () =>
      env.ctl.offer(() => {
        if (!env.ea.promptAndReauthenticate()) armAuthRetry();
      }, "Auth failed");

    armAuthRetry();
    assert.equal(env.statusText.textContent, "Auth failed");
    assert.ok(env.retry());

    // First click: user cancels prompt -> stays armed.
    env.clickRetry();
    assert.deepEqual(env.assigned, []);
    assert.equal(env.statusText.textContent, "Auth failed");
    assert.ok(env.retry());

    assert.equal(env.retry()?.className, "status-retry");

    // Second click: user enters whitespace -> stays armed.
    env.clickRetry();
    assert.deepEqual(env.assigned, []);
    assert.ok(env.retry());

    // Third click: user enters a token -> navigates and stays released.
    env.clickRetry();
    assert.deepEqual(env.assigned, ["/?token=fresh-token"]);
    assert.equal(env.retry(), null);

    assert.equal(env.retry(), null);
  });
});

describe("public/reconnect.js terminal refusals (#779)", () => {
  const refusedTab = () => ({
    cwd: "/tmp/baoclaw-e2e",
    wsOpened: true,
    reconnectAttempts: 0,
    reconnectTimer: null,
  });

  const opts = (env: ReturnType<typeof loadReconnect>, over = {}) => {
    const told: string[] = [];
    let retries = 0;
    let status = "";
    return {
      told,
      get retries() {
        return retries;
      },
      get status() {
        return status;
      },
      value: {
        isActive: true,
        cwd: "/tmp/baoclaw-e2e",
        setStatus: (t: string) => {
          status = t;
          env.statusText.textContent = t;
        },
        onRetry: () => {
          retries += 1;
        },
        addSystemMessage: (t: string) => told.push(t),
        ...over,
      },
    };
  };

  test("every code the server can close with is terminal to the client", () => {
    const { cc } = loadReconnect();
    // Enumerated from the server module, never transcribed: a fifth `CLOSE_*`
    // export must fail HERE, on the client's actual behaviour, until the table
    // learns about it. A hand-written list let 4404/4405 drift silently.
    const serverCodes = Object.entries(wsRejectModule)
      .filter(([name]) => name.startsWith("CLOSE_"))
      .map(([, value]) => value as number);
    assert.ok(serverCodes.length >= 5, `found ${serverCodes.length} CLOSE_*`);
    assert.ok(serverCodes.includes(CLOSE_SESSION_NOT_ALLOWED));
    assert.ok(serverCodes.includes(CLOSE_WORKSPACE_NOT_ALLOWED));
    assert.ok(serverCodes.includes(CLOSE_TRUST_DENIED));
    assert.ok(serverCodes.includes(CLOSE_DAEMON_INCOMPATIBLE));
    assert.ok(serverCodes.includes(CLOSE_QUIT));
    // A refusal is terminal on its CODE. `/quit` is the exception — `1000` on its
    // own is a clean close from anything (a proxy hanging up, a page put away),
    // so it parks the tab only when it carries the reason the gateway sends
    // (#783). Both directions are asserted: the code alone is transient, and any
    // OTHER reason on 1000 is transient too.
    for (const code of serverCodes.filter((c) => c !== CLOSE_QUIT)) {
      assert.equal(cc.classifyClose(code), "terminal", String(code));
      assert.notEqual(cc.labelFor(code), "Connection refused", String(code));
      assert.match(cc.hintFor(code), /\w/, `no remediation for ${code}`);
    }
    assert.equal(cc.classifyClose(CLOSE_QUIT, QUIT_REASON), "terminal");
    assert.notEqual(cc.labelFor(CLOSE_QUIT, QUIT_REASON), "Connection refused");
    assert.match(cc.hintFor(CLOSE_QUIT, QUIT_REASON), /Retry/);
    // Any OTHER reason on 1000 is still a clean close, not a decision: a proxy
    // that supplies its own reason must not park the tab.
    assert.equal(cc.classifyClose(CLOSE_QUIT, "normal closure"), "transient");
    assert.equal(
      cc.labelFor(CLOSE_QUIT, "normal closure"),
      "Connection refused",
    );
    assert.equal(cc.hintFor(CLOSE_QUIT, "normal closure"), "");
    // Transient: a daemon restart, a dropped network, and a clean 1000.
    for (const code of [1000, 1006, 1012, 1013, 4000, 4402, 4406]) {
      assert.equal(cc.classifyClose(code), "transient", String(code));
      assert.equal(cc.hintFor(code), "", String(code));
    }
  });

  test("a refused workspace parks the tab instead of retrying it", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);

    const plan = await env.rc.handleClose(tab, { code: 4403 }, o.value);
    // Nothing is scheduled: `onopen` already zeroed the budget, so a plan here
    // would repeat the refusal at base delay forever.
    assert.equal(plan, null);
    assert.equal((tab as Record<string, unknown>).terminal, 4403);
    assert.equal(tab.reconnectAttempts, 0);
    // The armed control repaints the bar itself; `setStatus` is only the
    // fallback for a page without one.
    assert.match(env.statusText.textContent ?? "", /Workspace not allowed/);
    assert.ok(env.retry(), "a Retry control is offered");
    assert.equal(o.told.length, 1);
    assert.match(o.told[0], /\/tmp\/baoclaw-e2e/);
    assert.match(o.told[0], /will not reconnect on its own/);

    // The operator's click is the only thing that re-opens it, and it clears
    // the park so the next refusal can park it again.
    env.clickRetry();
    assert.equal((tab as Record<string, unknown>).terminal, false);
    assert.equal(o.retries, 1);
  });

  test("4403 outside-roots park does not tell the operator to recreate an existing folder (#937)", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const outTab = refusedTab();
    const outOpts = opts(env);
    await env.rc.handleClose(
      outTab,
      {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_OUTSIDE_ROOTS_REASON,
      },
      outOpts.value,
    );
    assert.equal(outOpts.told.length, 1);
    assert.doesNotMatch(outOpts.told[0], /recreate/i);
    assert.match(
      outOpts.told[0],
      /KERVAN_WEB_ALLOWED_ROOTS|web\.allowed_roots/,
    );

    const missTab = refusedTab();
    const missOpts = opts(env);
    await env.rc.handleClose(
      missTab,
      {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_MISSING_REASON,
      },
      missOpts.value,
    );
    assert.equal(missOpts.told.length, 1);
    assert.match(missOpts.told[0], /Recreate/);

    const cardTab = refusedTab();
    const cardOpts = opts(env);
    await env.rc.handleClose(
      cardTab,
      {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_TRUST_CARD_REASON,
      },
      cardOpts.value,
    );
    assert.equal(cardOpts.told.length, 1);
    assert.match(cardOpts.told[0], /Workspace not validated/);

    for (const legacyReason of [undefined, ""]) {
      const legacyTab = refusedTab();
      const legacyOpts = opts(env);
      await env.rc.handleClose(
        legacyTab,
        { code: CLOSE_WORKSPACE_NOT_ALLOWED, reason: legacyReason },
        legacyOpts.value,
      );
      assert.equal(legacyOpts.told.length, 1);
      assert.match(legacyOpts.told[0], /Workspace not allowed/);
    }

    // The bare pre-#937 reason a half-upgraded gateway sends (#952) is
    // root-scope provenance: the park must carry the "allow its root"
    // remediation, never the base entry's "Recreate the folder" hint for a
    // folder that exists on the host.
    const bareTab = refusedTab();
    const bareOpts = opts(env);
    await env.rc.handleClose(
      bareTab,
      { code: CLOSE_WORKSPACE_NOT_ALLOWED, reason: "workspace-not-allowed" },
      bareOpts.value,
    );
    assert.equal(bareOpts.told.length, 1);
    assert.match(bareOpts.told[0], /Workspace outside allowed roots/);
    assert.match(
      bareOpts.told[0],
      /KERVAN_WEB_ALLOWED_ROOTS|web\.allowed_roots/,
    );
    assert.doesNotMatch(bareOpts.told[0], /Recreate/i);

    // Any future cause suffix shares the provenance rule: an unknown
    // `workspace-not-allowed:*` reason is a roots story until the client
    // learns otherwise, so it keeps the roots hint rather than inheriting the
    // base row's mixed one.
    const futureTab = refusedTab();
    const futureOpts = opts(env);
    await env.rc.handleClose(
      futureTab,
      {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: "workspace-not-allowed:future-cause",
      },
      futureOpts.value,
    );
    assert.equal(futureOpts.told.length, 1);
    assert.match(futureOpts.told[0], /Workspace outside allowed roots/);
  });

  test("a `/quit` close parks the tab instead of reconnecting (#783)", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);

    const plan = await env.rc.handleClose(
      tab,
      { code: CLOSE_QUIT, reason: QUIT_REASON },
      o.value,
    );
    // 1000 is why `/quit` was a no-op in the web UI: the close was read as a
    // transient drop, so the tab reconnected about a second later.
    assert.equal(plan, null);
    assert.equal((tab as Record<string, unknown>).terminal, CLOSE_QUIT);
    assert.equal(o.told.length, 1);
    assert.match(o.told[0], /Tab quit/);
    assert.ok(env.retry(), "the operator gets a way back");
    assert.equal(env.statusText.textContent, "Tab quit");

    // The park remembers WHY it is parked, not just the code: `armParkedRetry`
    // re-labels the control on every tab activation, and a code-only lookup
    // relabels a quit tab "Connection refused".
    env.rc.armParkedRetry(tab, {
      onRetry: () => {},
      cwd: "/tmp/baoclaw-e2e",
    });
    assert.equal(env.statusText.textContent, "Tab quit");
  });

  test("a bare 1000 is a clean close, not a decision, and still retries (#783)", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);

    // No reason: a proxy hanging up, a page put away. Retrying is correct.
    const plan = await env.rc.handleClose(tab, { code: 1000 }, o.value);
    assert.ok(plan, "a clean close still gets a bounded retry");
    assert.equal((tab as Record<string, unknown>).terminal, undefined);
    assert.equal(o.told.length, 0, "nothing parked, nothing announced");
    assert.equal(env.retry(), null);
  });

  test("a transient close still schedules a bounded retry", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);

    const plan = await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.ok(plan && plan.delayMs > 0, "a drop is retried");
    assert.equal((tab as Record<string, unknown>).terminal, undefined);
    assert.equal(tab.reconnectAttempts, 1);
    assert.equal(env.retry(), null);
  });

  test("the transient budget still exhausts and hands over to the operator", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1) {
      await env.rc.handleClose(tab, { code: 1006 }, o.value);
    }
    assert.ok(env.retry(), "spent budget offers a Retry control");
  });

  test("an inactive refused tab records the reason without stealing the status bar", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env, { isActive: false });

    const plan = await env.rc.handleClose(tab, { code: 4401 }, o.value);
    assert.equal(plan, null);
    assert.equal((tab as Record<string, unknown>).terminal, 4401);
    assert.equal(o.told.length, 1);
    assert.equal(env.statusText.textContent, "", "active tab keeps its status");
    assert.equal(env.retry(), null);
  });

  test("re-activating a parked tab replaces the control instead of stacking one", () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab: Record<string, unknown> = { terminal: 4403 };
    let retries = 0;
    const arm = () =>
      env.rc.armParkedRetry(tab, {
        onRetry: () => {
          retries += 1;
        },
        cwd: "/tmp/gone",
      });

    // The operator comes back to the tab, three times.
    arm();
    arm();
    arm();
    // One click, one reconnect: stacked listeners used to fire N handshakes and
    // grew with every tab switch for the life of the page (#779 review).
    assert.ok(env.retry());

    env.clickRetry();
    assert.equal(retries, 1);
    assert.equal(env.retry(), null);
  });

  test("a reconnect in another tab does not disarm this tab's control", () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab: Record<string, unknown> = { terminal: 4403 };
    env.rc.armParkedRetry(tab, { onRetry: () => {}, cwd: "/tmp/gone" });
    assert.ok(env.retry());

    // Another tab's socket opening is not this tab coming back: releasing here
    // left the bar reading "click to retry" with nothing behind it.
    env.dispatchWindow({ type: "kervan:connected", detail: { cwd: "/other" } });
    assert.ok(env.retry());

    // Its own reconnect does release the control.
    env.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/tmp/gone" },
    });
    assert.equal(env.retry(), null);
    assert.equal((tab as Record<string, unknown>).terminal, 4403);
  });

  test("releasing a control puts the status line back", () => {
    const env = loadReconnect({ withStatusBar: true });
    env.statusText.textContent = "Reconnecting in 3s…";
    env.statusText.className = "warning";
    env.ctl.offer(() => {}, "Workspace not allowed", "/tmp/gone");
    assert.equal(env.statusText.textContent, "Workspace not allowed");
    assert.ok(env.retry());

    // Released by this tab coming back. Leaving its own text behind meant the
    // line still read "click to retry" — or "Auth failed" — with no control
    // under it, and the operator clicking a dead sentence (#779 review).
    env.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/tmp/gone" },
    });
    assert.equal(env.retry(), null);
    assert.equal(env.statusText.textContent, "Reconnecting in 3s…");
    assert.equal(env.statusText.className, "warning");
  });

  test("a spent budget with no control bundle says so instead of nothing", async () => {
    // The offer was the only thing that repainted the bar, so a half-deploy
    // without the control bundle left "Reconnecting in 15s…" standing forever on
    // a tab with no timer — the exact lie #779 exists to kill (#789 review).
    const env = loadReconnect({ withStatusBar: true, withoutControl: true });
    const tab = refusedTab();
    const o = opts(env);
    let plan: unknown = "unset";
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      plan = await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.equal(plan, null, "nothing left to schedule");
    assert.equal(env.retry(), null, "and no control to offer");
    assert.match(o.status, /Disconnected/);
    assert.match(o.status, /switch tabs or reload/);
    // A row as well as the bar: `#status-text` is inside the sidebar, which is a
    // closed off-canvas drawer on a phone, and a sentence nobody can see is not a
    // report (#789 review, round 2).
    assert.equal(o.told.length, 1, "exactly one row, not one per attempt");
    assert.match(o.told[0], /\u26D4/);
    assert.match(o.told[0], /retry budget spent/);
    assert.match(o.told[0], /switch tabs or reload/);
  });

  test("a background tab that spends its budget still gets the row", async () => {
    // The park writes its row whether or not the tab is active; the budget path
    // was silent for a background tab, so a dead tab came forward with no
    // explanation of what happened to it (#789 review, round 3). What brings it
    // back is activation (`reviveIfDead` reconnects; `armParkedRetry` returns
    // early for a tab that is not parked), so the row says exactly that.
    const env = loadReconnect({ withStatusBar: true, withoutControl: true });
    const tab = refusedTab();
    const o = opts(env, { isActive: false });
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.equal(o.told.length, 1, "one row, in its own transcript");
    assert.match(o.told[0], /retry budget spent/);
    assert.match(o.told[0], /switch back to this tab/);
    assert.doesNotMatch(
      o.told[0],
      /no Retry control on this page/,
      "and does not claim the page has no control when it may",
    );
    assert.equal(o.status, "", "and the active tab's bar is untouched");
    assert.equal(env.retry(), null, "and no control is armed for it");
  });

  test("an active tab with no status bar still says so in the row", async () => {
    // The other way `offer` returns null with the bundle present: the page has no
    // `#status-bar`/`#status-text` at all (a stale index.html). Same sentence, and
    // the row is now the only report there is (#789 review, round 5).
    const env = loadReconnect();
    const tab = refusedTab();
    const o = opts(env);
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.equal(env.retry(), null, "there is no bar to put a control in");
    assert.equal(o.told.length, 1);
    assert.match(o.told[0], /no Retry control on this page/);
    assert.match(o.told[0], /switch tabs or reload/);
  });

  test("a background tab never arms the active tab's control", async () => {
    // One bar, and the active tab owns it: arming a background tab's retry there
    // would put a live button under another tab's status line (#789 review,
    // round 4 caught the guard this pins).
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env, { isActive: false });
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.equal(env.retry(), null);
    assert.equal(o.status, "");
    assert.equal(o.told.length, 1, "and its own transcript still says why");
    assert.match(o.told[0], /switch back to this tab/);
  });

  test("a caller that omits setStatus does not throw on a scheduled retry", async () => {
    // `app.js` always supplies it; the optional chain is what keeps the policy
    // safe for the next caller (#789 review, round 4).
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const value = { ...opts(env).value, setStatus: undefined };
    const plan = await env.rc.handleClose(tab, { code: 1006 }, value);
    assert.equal(typeof plan?.delayMs, "number", "a retry was scheduled");
  });

  test("a caller that omits addSystemMessage does not throw on the fallback", async () => {
    // `app.js` always supplies it, but the optional chain is what keeps the
    // policy safe for the next caller (#789 review, round 3).
    const env = loadReconnect({ withStatusBar: true, withoutControl: true });
    const tab = refusedTab();
    const value = { ...opts(env).value, addSystemMessage: undefined };
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      await env.rc.handleClose(tab, { code: 1006 }, value);
    assert.equal(env.retry(), null);
  });

  test("the budget-spent and auth controls are scoped to their own tab", async () => {
    // Both arming sites used to pass no `cwd`, so ANY tab connecting released
    // them — a "click to retry" nobody could satisfy.
    const spent = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    for (let i = 0; i <= spent.rc.MAX_RECONNECT_ATTEMPTS; i += 1)
      await spent.rc.handleClose(tab, { code: 1006 }, opts(spent).value);
    assert.ok(spent.retry());
    spent.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/other" },
    });
    assert.ok(spent.retry(), "another tab's connect must not disarm it");
    spent.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/tmp/baoclaw-e2e" },
    });
    assert.equal(spent.retry(), null);

    const dead = loadReconnect({ withStatusBar: true, fetchStatus: 401 });
    const refused = refusedTab();
    refused.wsOpened = false;
    // No budget is involved on this path: it arms once and returns null.
    assert.equal(
      await dead.rc.handleClose(refused, { code: 1006 }, opts(dead).value),
      null,
    );
    assert.equal(dead.retry()?.textContent, "Retry");
    assert.equal(dead.statusText.textContent, "Auth failed");
    dead.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/other" },
    });
    assert.ok(dead.retry(), "another tab's connect must not disarm it");
  });

  test("a close superseded during the auth probe touches nothing", async () => {
    const env = loadReconnect({ withStatusBar: true, fetchStatus: 200 });
    const tab = refusedTab();
    tab.wsOpened = false; // refused before init, so the probe runs
    const o = opts(env);
    // The operator (or a tab switch) opened a newer socket while we awaited.
    const plan = await env.rc.handleClose(
      tab,
      { code: 1006 },
      {
        ...o.value,
        stillCurrent: () => false,
      },
    );
    assert.equal(plan, null);
    assert.equal(tab.reconnectAttempts, 0);
    assert.equal(env.retry(), null);
    assert.equal(env.probeCalls, 1);
  });

  test("a parked background tab arms its retry control when activated", () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab: Record<string, unknown> = { terminal: 4403 };
    let retries = 0;

    // The park happened while the tab was in the background, so the status bar
    // was never armed for it: activating the tab is what brings it up.
    assert.equal(
      env.rc.armParkedRetry(tab, {
        onRetry: () => {
          retries += 1;
        },
      }),
      true,
    );
    assert.ok(env.retry());
    assert.match(env.statusText.textContent ?? "", /Workspace not allowed/);
    env.clickRetry();
    assert.equal(tab.terminal, false);
    assert.equal(retries, 1);

    // A tab that was never parked keeps its own status AND releases the control:
    // `activateTab` calls this on every switch, and a control left on the bar
    // under the text "Connected" is a live button that spends a refused upgrade.
    tab.terminal = 4403; // the click above cleared the park
    env.rc.armParkedRetry(tab, { onRetry: () => {} });
    assert.ok(env.retry());
    assert.equal(env.rc.armParkedRetry({}, { onRetry: () => {} }), false);
    assert.equal(env.retry(), null);
  });

  test("a tab switch must not revive a parked tab", () => {
    const { rc } = loadReconnect();
    let connected = 0;
    const tab: Record<string, unknown> = { terminal: 4403, ws: null };
    assert.equal(
      rc.reviveIfDead(tab, "/tmp/gone", () => {
        connected += 1;
      }),
      false,
    );
    assert.equal(connected, 0);

    // A tab that was never refused still revives.
    assert.equal(
      rc.reviveIfDead({}, "/tmp/gone", () => {
        connected += 1;
      }),
      true,
    );
    assert.equal(connected, 1);
  });

  test("a terminal refusal never probes the cookie route", async () => {
    const env = loadReconnect({ withStatusBar: true, fetchStatus: 401 });
    const tab = refusedTab();
    tab.wsOpened = false; // refused before init, so the probe would run
    const o = opts(env);
    await env.rc.handleClose(tab, { code: 4403 }, o.value);
    // A 401 probe would have replaced the message with an auth prompt and
    // dropped the reason: the classification must come first.
    assert.equal(env.probeCalls, 0);
    assert.match(env.statusText.textContent ?? "", /Workspace not allowed/);
  });

  test("a refused handshake with a dead cookie still arms the auth retry", async () => {
    const env = loadReconnect({ withStatusBar: true, fetchStatus: 401 });
    const tab = refusedTab();
    tab.wsOpened = false;
    const o = opts(env);
    const plan = await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.equal(env.probeCalls, 1);
    assert.equal(plan, null);
    assert.match(env.statusText.textContent ?? "", /Auth failed/);
  });
});
