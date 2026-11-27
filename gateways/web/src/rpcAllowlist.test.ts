import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { RPC_ALLOWED_METHODS, isRpcMethodAllowed } from "./rpcAllowlist.js";

function appJsPath(): string {
  const candidate = fs.existsSync(path.resolve("gateways/web/public/app.js"))
    ? path.resolve("gateways/web/public/app.js")
    : path.resolve("public/app.js");
  return candidate;
}

describe("isRpcMethodAllowed", () => {
  test("allows every method the frontend sends", () => {
    // Sample from the management panels / tab plumbing in public/app.js.
    const used = [
      "session.tokens",
      "talkTail",
      "searchHistory",
      "projectsList",
      "config.model",
      "switchModel",
      "toolHealth",
      "memoryList",
      "cronList",
      "listMcpServers",
      "mcpRefresh",
      "taskList",
      "taskStop",
      "teamList",
      "catalogWhy",
      "catalogHistory",
    ];
    for (const m of used) assert.equal(isRpcMethodAllowed(m), true, m);
  });

  test("rejects daemon mutation / trust / config surface", () => {
    for (const m of [
      // Phantom method: no such ClientMethod exists in the daemon.
      "teamGet",
      "config.set",
      "config.reload",
      "config.show",
      "trust.add",
      "trust.revoke",
      "trust.list",
      "permissionResponse",
      "submitMessage",
      "compact",
      "abort",
      "mailboxList",
      "",
      undefined,
      null,
      42,
    ]) {
      assert.equal(isRpcMethodAllowed(m as never), false, String(m));
    }
  });

  test("durable-state mutators are not reachable through the passthrough", () => {
    for (const m of [
      "cronAdd",
      "cronToggle",
      "cronRemove",
      "taskCreate",
      "specRun",
      // The spec management family stays bridge-only: no browser consumer.
      "specList",
      "specNew",
      "specShow",
      "specStatus",
      "specEdit",
      "gitCommit",
      "memoryAdd",
      "memoryDelete",
      "projectsNew",
    ]) {
      assert.equal(isRpcMethodAllowed(m), false, m);
    }
  });

  test("allowlist entries are unique and non-empty", () => {
    assert.ok(RPC_ALLOWED_METHODS.size > 0);
    assert.equal(RPC_ALLOWED_METHODS.has(""), false);
  });

  test("every rpc method literal in public/app.js is allowlisted", () => {
    // Contract guard against allowlist/frontend drift: any `panelRpc("X"`
    // or `method: "X"` literal the page can send must be enumerated in
    // RPC_ALLOWED_METHODS, or the daemon call hard-fails with
    // "Unsupported rpc method". Re-adding a dead panel or a new RPC call
    // without growing the allowlist must fail here.
    const panelsPath = appJsPath().replace(/app\.js$/, "panels.js");
    const code =
      fs.readFileSync(appJsPath(), "utf-8") +
      "\n" +
      fs.readFileSync(panelsPath, "utf-8");
    const literals = new Set<string>();
    for (const match of code.matchAll(/panelRpc\(\s*"([^"]+)"/g)) {
      literals.add(match[1]);
    }
    for (const match of code.matchAll(/method:\s*"([^"]+)"/g)) {
      literals.add(match[1]);
    }
    assert.ok(literals.size > 0, "expected rpc method literals in app.js");
    for (const m of literals) {
      assert.equal(
        isRpcMethodAllowed(m),
        true,
        `app.js sends "${m}" but it is not in RPC_ALLOWED_METHODS`,
      );
    }
  });

  test("every allowlisted method is still sent by the frontend", () => {
    // Inverse direction of the drift guard: an entry with no sender is
    // dead allowlist surface and must be removed (wire-or-remove).
    const panelsPath = appJsPath().replace(/app\.js$/, "panels.js");
    // `talkTail` is sent from tabHistory.js since #765; the graph RPCs moved
    // into their own bundle in #770.
    const historyPath = appJsPath().replace(/app\.js$/, "tabHistory.js");
    const graphPath = appJsPath().replace(/app\.js$/, "graphVisualizer.js");
    const code =
      fs.readFileSync(appJsPath(), "utf-8") +
      "\n" +
      fs.readFileSync(panelsPath, "utf-8") +
      "\n" +
      fs.readFileSync(historyPath, "utf-8") +
      "\n" +
      fs.readFileSync(graphPath, "utf-8");
    for (const m of RPC_ALLOWED_METHODS) {
      const sent =
        code.includes(`panelRpc("${m}"`) ||
        code.includes(`panelRpc('${m}'`) ||
        new RegExp(`method:\\s*"${m.replace(".", "\\.")}"`).test(code);
      assert.ok(sent, `allowlisted "${m}" has no sender in app.js`);
    }
  });
});
