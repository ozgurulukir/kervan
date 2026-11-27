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
    promptReturn?: string | null;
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

  const sandbox: Record<string, unknown> = {
    URL,
    URLSearchParams,
    document: { getElementById: () => null },
    location,
    history,
    sessionStorage,
    prompt: () => opts.promptReturn ?? null,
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
    },
    assigned,
    replaced,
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
});
