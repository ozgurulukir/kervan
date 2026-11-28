import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

// The browser guard is a classic script shared with app.js; importing it for
// side effects publishes the pure decision helper on globalThis.
import "../public/rpcErrorGuard.js";

const guard = (globalThis as any).KervanRpcErrorGuard as {
  rpcResultError(msg: unknown): string | null;
};

describe("rpcResultError (central RPC error guard)", () => {
  test("detects every rejected durable RPC action", () => {
    for (const method of [
      "cronAdd",
      "cronToggle",
      "cronRemove",
      "taskCreate",
      "specRun",
      "gitCommit",
      "memoryDelete",
      "projectsNew",
    ]) {
      assert.equal(
        guard.rpcResultError({
          type: "rpcResult",
          method,
          data: { error: "Unsupported rpc method" },
        }),
        "Unsupported rpc method",
        method,
      );
    }
  });

  test("generic: surfaces any data.error from any method", () => {
    assert.equal(
      guard.rpcResultError({
        type: "rpcResult",
        method: "config.model",
        data: { error: "boom" },
      }),
      "boom",
    );
    assert.equal(
      guard.rpcResultError({
        type: "rpcResult",
        method: "anything",
        data: { error: 42 },
      }),
      "42",
    );
  });

  test("ignores successful results and non-rpc messages", () => {
    assert.equal(
      guard.rpcResultError({ type: "rpcResult", data: { ok: true } }),
      null,
    );
    assert.equal(
      guard.rpcResultError({ type: "stream", data: { error: "x" } }),
      null,
    );
    assert.equal(
      guard.rpcResultError({ type: "rpcResult", data: { error: "" } }),
      null,
    );
    assert.equal(
      guard.rpcResultError({ type: "rpcResult", data: { error: 0 } }),
      null,
    );
    assert.equal(
      guard.rpcResultError({ type: "rpcResult", data: { error: false } }),
      null,
    );
    assert.equal(guard.rpcResultError(null), null);
    assert.equal(guard.rpcResultError(undefined), null);
    assert.equal(guard.rpcResultError("rpcResult"), null);
  });

  test("app.js routes every rpcResult through the guard before success handlers", () => {
    const here = dirname(fileURLToPath(import.meta.url));
    const app = readFileSync(resolve(here, "../public/app.js"), "utf8");

    // The guard is consulted in the single WebSocket message funnel and a
    // rejected result is surfaced before handleTabMessage can silently reload.
    assert.match(app, /KervanRpcErrorGuard\?\.rpcResultError\(msg\)/);
    assert.match(
      app,
      /if \(rpcErr\) \{[\s\S]*?showRpcError\(rpcErr, msg\.method, tab\.cwd === activeTab\);[\s\S]*?return;/,
    );

    // The banner renders the untrusted error with textContent only.
    const start = app.indexOf("function showRpcError");
    assert.notEqual(start, -1, "showRpcError helper must exist in app.js");
    const block = app.slice(start, app.indexOf("\n}", start) + 2);
    assert.match(block, /textContent/);
    assert.doesNotMatch(block, /innerHTML/);
  });

  test("showRpcError renders an XSS-safe banner and panel notice", () => {
    const here = dirname(fileURLToPath(import.meta.url));
    const app = readFileSync(resolve(here, "../public/app.js"), "utf8");
    const start = app.indexOf("function showRpcError");
    const fnSrc = app.slice(start, app.indexOf("\n}", start) + 2);

    const makeEl = () => {
      const el: any = {
        style: {},
        classList: { contains: () => false, add() {}, remove() {} },
        children: [] as any[],
        _text: "",
        setAttribute() {},
        addEventListener() {},
        appendChild(c: any) {
          el.children.push(c);
        },
        remove() {
          el._removed = true;
        },
        get textContent() {
          return el._text;
        },
        set textContent(v: string) {
          el._text = String(v);
          el.children.length = 0;
        },
      };
      return el;
    };

    let bannerEl: any = null;
    const doc: any = {
      getElementById: (id: string) =>
        id === "rpc-error-banner" ? bannerEl : null,
      createElement: () => {
        const el = makeEl();
        if (!bannerEl) bannerEl = el;
        return el;
      },
      body: { appendChild() {} },
    };
    const panelBody = makeEl();
    const panelOverlay: any = { classList: { contains: () => false } };
    // Only an RPC initiated by the open panel may replace its body (#766).
    const panelRpcOwners = new Map<string, string>([
      ["config.model", "panel"],
      ["catalogWhy", "graph"],
    ]);
    const showRpcError = new Function(
      "document",
      "panelOverlay",
      "panelBody",
      "panelRpcOwners",
      `${fnSrc}; return showRpcError;`,
    )(doc, panelOverlay, panelBody, panelRpcOwners) as (
      m: string,
      method?: string,
    ) => void;

    showRpcError("Unsupported rpc method", "config.model");
    assert.ok(bannerEl, "banner created");
    assert.equal(bannerEl.textContent, "Action failed: Unsupported rpc method");
    assert.equal(panelBody.children.length, 1);
    assert.equal(panelBody.children[0].textContent, "Unsupported rpc method");
    assert.equal(panelBody.children[0].className, "panel-error");

    // A second error reuses the banner and never stacks stale notices.
    showRpcError("boom", "config.model");
    assert.equal(bannerEl.textContent, "Action failed: boom");
    assert.equal(panelBody.children.length, 1);
    assert.equal(panelBody.children[0].textContent, "boom");

    // A background/graph RPC must leave the open panel alone.
    const freshBody = makeEl();
    const overlayOpen: any = { classList: { contains: () => false } };
    const showRpcErrorOpen = new Function(
      "document",
      "panelOverlay",
      "panelBody",
      "panelRpcOwners",
      `${fnSrc}; return showRpcError;`,
    )(doc, overlayOpen, freshBody, panelRpcOwners) as (
      m: string,
      method?: string,
      isActiveTab?: boolean,
    ) => void;
    showRpcErrorOpen("graph failed", "catalogWhy");
    assert.equal(freshBody.children.length, 0, "graph RPC must not wipe panel");

    // A background tab's RPC failure must not wipe the active tab's panel (#766).
    showRpcErrorOpen("other tab failed", "config.model", false);
    assert.equal(
      freshBody.children.length,
      0,
      "background-tab RPC must not wipe active panel",
    );
  });
});
