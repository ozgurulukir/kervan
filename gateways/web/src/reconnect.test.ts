import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "fs";
import * as path from "path";
import * as vm from "vm";
import { fileURLToPath } from "url";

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
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  sandbox.window = sandbox;

  const src = fs.readFileSync(path.join(publicDir, "reconnect.js"), "utf-8");
  vm.runInNewContext(src, sandbox, { filename: "reconnect.js" });

  return {
    rc: sandbox.KervanReconnect as {
      classifyClose: (code: number) => string;
      armParkedRetry: (
        tab: Record<string, unknown>,
        opts: { onRetry: () => void },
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
      stripTokenFromAddressBar: () => boolean;
      promptAndReauthenticate: () => boolean;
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
  };
}

describe("public/reconnect.js cookie-only client hygiene (#733)", () => {
  test("stripTokenFromAddressBar drops ?token= without touching sessionStorage", () => {
    const env = loadReconnect();
    assert.equal(env.rc.stripTokenFromAddressBar(), true);
    assert.deepEqual(env.replaced, ["/?tab=1#top"]);
    assert.equal(env.storageTouches, 0);
  });

  test("promptAndReauthenticate navigates to /?token=<entered> without touching sessionStorage", () => {
    const env = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: "  fresh-token-123  ",
    });
    assert.equal(env.rc.promptAndReauthenticate(), true);
    assert.deepEqual(env.assigned, ["/?token=fresh-token-123"]);
    assert.equal(env.storageTouches, 0);
  });

  test("promptAndReauthenticate is a no-op when cancelled or blank", () => {
    const cancelled = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: null,
    });
    assert.equal(cancelled.rc.promptAndReauthenticate(), false);
    assert.deepEqual(cancelled.assigned, []);

    const blank = loadReconnect({
      href: "http://127.0.0.1:4200/",
      promptReturn: "   ",
    });
    assert.equal(blank.rc.promptAndReauthenticate(), false);
    assert.deepEqual(blank.assigned, []);
  });

  test("app.js never reads/writes sessionStorage or puts token in the WS URL", () => {
    const app = fs.readFileSync(path.join(publicDir, "app.js"), "utf-8");
    const rc = fs.readFileSync(path.join(publicDir, "reconnect.js"), "utf-8");
    assert.doesNotMatch(app, /\bsessionStorage\b/);
    assert.doesNotMatch(rc, /\bsessionStorage\b/);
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
        if (!env.rc.promptAndReauthenticate()) armAuthRetry();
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
    assert.equal(rc.classifyClose(4403), "terminal");
    assert.equal(rc.classifyClose(4401), "terminal");
    // Transient: a daemon restart, a dropped network, and a clean 1000.
    for (const code of [1000, 1006, 1012, 1013, 4000, 4404]) {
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
    assert.match(o.status, /Workspace not allowed/);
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

    // A tab that was never parked is left alone: activation keeps its status.
    assert.equal(env.rc.armParkedRetry({}, { onRetry: () => {} }), false);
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
    assert.match(o.status, /Workspace not allowed/);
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
