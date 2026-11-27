/**
 * The client module guard (#739).
 *
 * `app.js` reads five sibling bundles at top level, and a half-deploy used to throw
 * on the first read and take the whole page with it. These tests cover the guard
 * itself: what it returns when a module is absent, that the announcement happens
 * once, and — the part that rots silently — that its fallback vocabulary still
 * matches each module's real API.
 */
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const PUBLIC = new URL("../public/", import.meta.url);
const guardSource = fs.readFileSync(new URL("moduleGuard.js", PUBLIC), "utf8");

type AnyFn = (...args: unknown[]) => unknown;

interface Guard {
  loadModule: (
    file: string,
    module: unknown,
    deps: unknown,
  ) => Record<string, AnyFn>;
  moduleMember: (file: string, module: unknown, name: string) => AnyFn;
  missingModules: Set<string>;
}

/** The guard announces from a timer (see its header); this is that tick. */
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/** A value that answers every property access and every call with itself. */
const deep: unknown = new Proxy(function () {} as unknown as object, {
  get: (_t, prop) => (prop === "then" ? undefined : deep),
  apply: () => deep,
});

/** Run the browser module with a stand-in `window` (it only needs that one global). */
function loadGuard(overrides: Partial<Record<string, unknown>> = {}) {
  const window: { KervanModuleGuard?: { create: (d: object) => Guard } } = {};
  new Function("window", guardSource)(window);
  assert.ok(window.KervanModuleGuard, "moduleGuard.js must register itself");
  const said: string[] = [];
  const guard = window.KervanModuleGuard.create({
    setStatus: (text: string) => said.push("status: " + text),
    addSystemMessage: (html: string) => said.push("row: " + html),
    esc: (s: string) => s,
    isBooted: () => true,
    ...overrides,
  });
  return { guard, said };
}

const MODULES = [
  "tabHistory.js",
  "turnState.js",
  "toolCards.js",
  "attachments.js",
  "panels.js",
];

/** Load a real bundle the way the browser does, and build its API. */
function realApi(file: string): Record<string, unknown> {
  const window: Record<string, unknown> = {};
  const source = fs.readFileSync(new URL(file, PUBLIC), "utf8");
  new Function("window", "document", source)(window, deep);
  const registered = Object.values(window).find(
    (v): v is { create: (d: unknown) => Record<string, unknown> } =>
      !!v && typeof (v as { create?: unknown }).create === "function",
  );
  assert.ok(registered, `${file} must register a factory on window`);
  return registered.create(deep);
}

describe("loadModule (#739)", () => {
  test("a module that loaded is returned untouched", () => {
    const { guard } = loadGuard();
    const real = { push: () => "real" };
    assert.equal(
      guard.loadModule("tabHistory.js", { create: () => real }, {}),
      real,
    );
    assert.equal(guard.missingModules.size, 0, "nothing was reported missing");
  });

  test("an absent module costs its own methods and nothing else", () => {
    const { guard } = loadGuard();
    const stub = guard.loadModule("panels.js", undefined, {});
    // Every method the module owned is still callable: a surviving control cannot
    // hit "undefined is not a function" a minute after the page booted.
    for (const name of ["renderMemoryPanel", "renderTasksPanel"])
      assert.equal(typeof stub[name], "function", name);
    assert.equal(stub.renderMemoryPanel(), undefined);
    assert.deepEqual([...guard.missingModules], ["panels.js"]);
  });

  test("a factory that throws is treated as missing, not as fatal", () => {
    const { guard } = loadGuard();
    const stub = guard.loadModule(
      "turnState.js",
      {
        create: () => {
          throw new Error("boom");
        },
      },
      {},
    );
    // The pre-module behaviour: an unbounded transcript rather than a dead page.
    assert.equal(stub.capTranscriptFor(), 0);
    assert.equal(
      stub.askForTail?.(),
      undefined,
      "no method from another module",
    );
    assert.deepEqual([...guard.missingModules], ["turnState.js"]);
  });

  test("the loss is announced once, on the status line and in the transcript", async () => {
    const { guard, said } = loadGuard();
    const stub = guard.loadModule("attachments.js", undefined, {});
    stub.buildAttachments();
    stub.clearPendingImages();
    stub.clearPendingDocuments();
    await tick();
    assert.equal(
      said.length,
      2,
      "one status line and one row, not one per call",
    );
    assert.match(said[0], /status: attachments\.js did not load/);
    assert.match(said[1], /attachments\.js/);
  });

  test("a file nothing calls is still announced, from the timer", async () => {
    // Why the announcement is scheduled at all: `panels.js` is read near the end of
    // `app.js` and nothing may call into it during boot.
    const { guard, said } = loadGuard();
    guard.loadModule("panels.js", undefined, {});
    assert.deepEqual(said, [], "nothing yet - the page is still executing");
    await tick();
    assert.equal(said.length, 2, "and now it is named, once");
  });

  test("nothing is announced before the page can show it", async () => {
    const { guard, said } = loadGuard({ isBooted: () => false });
    const file = "toolCards.js";
    const stub = guard.loadModule(file, undefined, {});
    stub.addToolCall();
    await tick();
    assert.deepEqual(said, [], "no transcript exists yet");
    assert.deepEqual([...guard.missingModules], [file], "but it is remembered");
  });

  test("a static member falls back to a usable value", () => {
    const { guard } = loadGuard();
    // attachment bytes still render as bytes, without the module's formatter.
    assert.equal(
      guard.moduleMember("attachments.js", undefined, "formatFileSize")(2048),
      "2048 B",
    );
    const real = { formatFileSize: () => "real" };
    assert.equal(
      guard.moduleMember("attachments.js", real, "formatFileSize")(1),
      "real",
    );
  });
});

describe("app.js cannot destructure a method that is not there (#741)", () => {
  // The guard's vocabulary test above compares a module's *own* API with the stub.
  // It cannot see the other half of the same mistake: `app.js` reading a name off
  // the factory's RESULT when the module publishes it as a static. That shipped —
  // `const { mergeComposer } = turnState` was `undefined` on every page, and the
  // only assertions on it were source-text regexes that a dead read satisfies.
  const app = fs.readFileSync(new URL("app.js", PUBLIC), "utf8");

  /** Every `const {...} = <module>;` in app.js, keyed by the file it came from. */
  function destructures(): [string, string[]][] {
    const found: [string, string[]][] = [];
    for (const m of app.matchAll(/const \{([^}]+)\} =\s*(\w+);/g)) {
      const names = m[1]
        .split(",")
        .map((n) => n.trim())
        .filter(Boolean);
      // Which loadModule() call produced this variable? Its name is the binding.
      const bind = app.match(
        new RegExp(`const ${m[2]} = moduleGuard\\.loadModule\\(\\s*"([^"]+)"`),
      );
      if (bind) found.push([bind[1], names]);
    }
    return found;
  }

  test("every destructured name is a method the module returns", () => {
    const seen = destructures();
    assert.ok(seen.length >= 4, "the scan found app.js's module bindings");
    for (const [file, names] of seen) {
      const api = realApi(file);
      for (const name of names)
        assert.equal(
          typeof api[name],
          "function",
          `app.js destructures ${name} from ${file}, which does not return it`,
        );
    }
  });
});

describe("the fallback vocabulary still matches the modules (#739)", () => {
  for (const file of MODULES) {
    test(`${file}'s API is fully stubbed`, () => {
      const { guard } = loadGuard();
      const api = realApi(file);
      const stub = guard.loadModule(file, undefined, {});
      assert.deepEqual(
        Object.keys(stub).sort(),
        Object.keys(api).sort(),
        `${file}: a method without a stub returns undefined from an absent module`,
      );
    });
  }
});
