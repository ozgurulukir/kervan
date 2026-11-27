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
  } = {},
) {
  const assigned: string[] = [];
  const replaced: string[] = [];
  let storageTouches = 0;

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
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  sandbox.window = sandbox;

  const src = fs.readFileSync(path.join(publicDir, "reconnect.js"), "utf-8");
  vm.runInNewContext(src, sandbox, { filename: "reconnect.js" });

  return {
    rc: sandbox.KervanReconnect as {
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
