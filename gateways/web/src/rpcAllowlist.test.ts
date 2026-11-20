import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { RPC_ALLOWED_METHODS, isRpcMethodAllowed } from "./rpcAllowlist.js";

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
      "specList",
      "specNew",
      "specShow",
      "specStatus",
      "specEdit",
      "memoryList",
      "memoryAdd",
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
      "gitCommit",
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
});
