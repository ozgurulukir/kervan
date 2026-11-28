import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "fs";
import * as path from "path";
import * as vm from "vm";
import { fileURLToPath } from "url";
import {
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
} from "./wsReject.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

function loadReconnect(
  opts: {
    href?: string;
    promptReturn?: string | null | (() => string | null);
    withStatusBar?: boolean;
    fetchStatus?: number | null;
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
  const statusBar = {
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

  // Two bundles, one page: reconnect.js owns the close policy, entryAuth.js
  // owns the session secret (#779 split, to keep each file under the cap).
  for (const file of ["entryAuth.js", "reconnect.js"]) {
    const src = fs.readFileSync(path.join(publicDir, file), "utf-8");
    vm.runInNewContext(src, sandbox, { filename: file });
  }

  return {
    ea: sandbox.KervanEntryAuth as {
      stripTokenFromAddressBar: (loc?: unknown, hist?: unknown) => boolean;
      promptAndReauthenticate: (loc?: unknown) => boolean;
    },
    rc: sandbox.KervanReconnect as {
      classifyClose: (code: number) => string;
      labelFor: (code: number) => string;
      armParkedRetry: (
        tab: Record<string, unknown>,
        opts: { onRetry: () => void; cwd?: string },
      ) => boolean;
      handleClose: (
        tab: Record<string, unknown>,
        evt: { code?: number } | undefined,
        opts: Record<string, unknown>,
      ) => Promise<{ delayMs: number } | null>;
      reviveIfDead: (
        tab: Record<string, unknown>,
        cwd: string,
        connectTab: (cwd: string) => void,
      ) => boolean;
      MAX_RECONNECT_ATTEMPTS: number;
      offerManualReconnect: (
        onRetry: () => void,
        statusText?: string,
      ) => () => void;
    },
    assigned,
    replaced,
    statusBar,
    statusText,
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

  test("offerManualReconnect re-arms auth retry when prompt is cancelled", () => {
    const responses: Array<string | null> = [null, "   ", "fresh-token"];
    const env = loadReconnect({
      href: "http://127.0.0.1:4200/",
      withStatusBar: true,
      promptReturn: () => responses.shift() ?? null,
    });
    const armAuthRetry = () =>
      env.rc.offerManualReconnect(() => {
        if (!env.ea.promptAndReauthenticate()) armAuthRetry();
      }, "Auth failed");

    armAuthRetry();
    assert.equal(env.statusText.textContent, "Auth failed — click to retry");
    assert.equal(env.listenerCount("click"), 1);
    assert.equal(env.listenerCount("keydown"), 1);
    assert.equal(env.statusBar.getAttribute("role"), "button");

    // First click: user cancels prompt -> stays armed.
    env.statusBar.click();
    assert.deepEqual(env.assigned, []);
    assert.equal(env.statusText.textContent, "Auth failed — click to retry");
    assert.equal(env.listenerCount("click"), 1);
    assert.equal(env.listenerCount("keydown"), 1);
    assert.equal(env.statusBar.getAttribute("role"), "button");
    assert.equal(env.statusBar.classList.contains("status-retry"), true);

    // Second click: user enters whitespace -> stays armed.
    env.statusBar.click();
    assert.deepEqual(env.assigned, []);
    assert.equal(env.listenerCount("click"), 1);

    // Third click: user enters a token -> navigates and stays released.
    env.statusBar.click();
    assert.deepEqual(env.assigned, ["/?token=fresh-token"]);
    assert.equal(env.listenerCount("click"), 0);
    assert.equal(env.listenerCount("keydown"), 0);
    assert.equal(env.statusBar.getAttribute("role"), null);
    assert.equal(env.statusBar.classList.contains("status-retry"), false);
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

  test("only the gateway's refusal codes are terminal", () => {
    const { rc } = loadReconnect();
    // Every code the server can send, taken from the server module: a
    // hand-written list let 4404/4405 regress to "transient" silently.
    for (const code of [
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_WORKSPACE_NOT_ALLOWED,
      CLOSE_TRUST_DENIED,
      CLOSE_DAEMON_INCOMPATIBLE,
    ]) {
      assert.equal(rc.classifyClose(code), "terminal", String(code));
      assert.notEqual(rc.labelFor(code), "Connection refused", String(code));
    }
    // Transient: a daemon restart, a dropped network, and a clean 1000.
    for (const code of [1000, 1006, 1012, 1013, 4000, 4402, 4406]) {
      assert.equal(rc.classifyClose(code), "transient", String(code));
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
    assert.equal(env.listenerCount("click"), 1, "click-to-retry is armed");
    assert.equal(o.told.length, 1);
    assert.match(o.told[0], /\/tmp\/baoclaw-e2e/);
    assert.match(o.told[0], /will not reconnect on its own/);

    // The operator's click is the only thing that re-opens it, and it clears
    // the park so the next refusal can park it again.
    env.statusBar.click();
    assert.equal((tab as Record<string, unknown>).terminal, false);
    assert.equal(o.retries, 1);
  });

  test("a transient close still schedules a bounded retry", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);

    const plan = await env.rc.handleClose(tab, { code: 1006 }, o.value);
    assert.ok(plan && plan.delayMs > 0, "a drop is retried");
    assert.equal((tab as Record<string, unknown>).terminal, undefined);
    assert.equal(tab.reconnectAttempts, 1);
    assert.equal(env.listenerCount("click"), 0);
  });

  test("the transient budget still exhausts and hands over to the operator", async () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab = refusedTab();
    const o = opts(env);
    for (let i = 0; i <= env.rc.MAX_RECONNECT_ATTEMPTS; i += 1) {
      await env.rc.handleClose(tab, { code: 1006 }, o.value);
    }
    assert.equal(env.listenerCount("click"), 1, "spent budget arms a click");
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
    assert.equal(env.listenerCount("click"), 0);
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
    assert.equal(env.listenerCount("click"), 1);
    assert.equal(env.listenerCount("keydown"), 1);
    env.statusBar.click();
    assert.equal(retries, 1);
    assert.equal(env.listenerCount("click"), 0);
  });

  test("a reconnect in another tab does not disarm this tab's control", () => {
    const env = loadReconnect({ withStatusBar: true });
    const tab: Record<string, unknown> = { terminal: 4403 };
    env.rc.armParkedRetry(tab, { onRetry: () => {}, cwd: "/tmp/gone" });
    assert.equal(env.listenerCount("click"), 1);

    // Another tab's socket opening is not this tab coming back: releasing here
    // left the bar reading "click to retry" with nothing behind it.
    env.dispatchWindow({ type: "kervan:connected", detail: { cwd: "/other" } });
    assert.equal(env.listenerCount("click"), 1);

    // Its own reconnect does release the control.
    env.dispatchWindow({
      type: "kervan:connected",
      detail: { cwd: "/tmp/gone" },
    });
    assert.equal(env.listenerCount("click"), 0);
    assert.equal((tab as Record<string, unknown>).terminal, 4403);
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
    assert.equal(env.listenerCount("click"), 0);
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
    assert.equal(env.listenerCount("click"), 1);
    assert.match(env.statusText.textContent ?? "", /Workspace not allowed/);
    env.statusBar.click();
    assert.equal(tab.terminal, false);
    assert.equal(retries, 1);

    // A tab that was never parked keeps its own status AND releases the control:
    // `activateTab` calls this on every switch, and a control left on the bar
    // under the text "Connected" is a live button that spends a refused upgrade.
    tab.terminal = 4403; // the click above cleared the park
    env.rc.armParkedRetry(tab, { onRetry: () => {} });
    assert.equal(env.listenerCount("click"), 1);
    assert.equal(env.rc.armParkedRetry({}, { onRetry: () => {} }), false);
    assert.equal(env.listenerCount("click"), 0);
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
