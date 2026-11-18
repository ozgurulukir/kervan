import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { sanitizeRpcParams } from "./rpcParams.js";
import { RPC_ALLOWED_METHODS, isRpcMethodAllowed } from "./rpcAllowlist.js";

describe("sanitizeRpcParams", () => {
  test("every allowlisted method has a schema", () => {
    // The allowlist and the schema map must grow together — a method
    // without a schema fails closed (never forwarded), which would break
    // a panel the allowlist just enabled.
    for (const m of RPC_ALLOWED_METHODS) {
      const res = sanitizeRpcParams(m, {});
      assert.notEqual(
        (res as { error?: string }).error,
        `No param schema for rpc method: ${m}`,
        m,
      );
    }
  });

  test("unit-variant methods drop client params entirely", () => {
    // The daemon deserializes unit variants from a missing params key;
    // forwarding {} would fail there (see app.js panelRpc).
    const res = sanitizeRpcParams("config.model", { smuggled: true });
    assert.equal(res.ok, true);
    assert.equal(res.ok && res.params, undefined);
    assert.equal(sanitizeRpcParams("toolHealth", undefined).ok, true);
    assert.equal(sanitizeRpcParams("teamList", null).ok, true);
  });

  test("unknown keys are dropped, known keys are kept", () => {
    const res = sanitizeRpcParams("switchModel", {
      model: "gpt-x",
      api_key: "forged",
      cwd: "/etc",
      extra: { nested: 1 },
    });
    assert.deepEqual(res.ok && res.params, { model: "gpt-x" });
  });

  test("required string params are enforced", () => {
    const missing = sanitizeRpcParams("switchModel", {});
    assert.equal(missing.ok, false);
    assert.match(
      missing.ok === false ? missing.error : "",
      /'model' is required/,
    );

    const wrongType = sanitizeRpcParams("gitCommit", { message: 42 });
    assert.equal(wrongType.ok, false);
    assert.match(
      wrongType.ok === false ? wrongType.error : "",
      /'message' must be a string/,
    );

    const empty = sanitizeRpcParams("memoryDelete", { id: "  " });
    assert.equal(empty.ok, false);
  });

  test("non-object params are rejected for object-schema methods", () => {
    for (const raw of [undefined, null, "string", 42, ["array"]]) {
      const res = sanitizeRpcParams("gitCommit", raw);
      assert.equal(res.ok, false, String(raw));
      assert.match(
        res.ok === false ? res.error : "",
        /requires an object params/,
      );
    }
  });

  test("optional numbers are type-checked and clamped", () => {
    const ok = sanitizeRpcParams("talkTail", { count: 100 });
    assert.deepEqual(ok.ok && ok.params, { count: 100 });

    const clamped = sanitizeRpcParams("talkTail", { count: 99_999 });
    assert.deepEqual(clamped.ok && clamped.params, { count: 1000 });

    const floored = sanitizeRpcParams("searchHistory", {
      query: "x",
      max_results: 3.7,
    });
    assert.deepEqual(floored.ok && floored.params, {
      query: "x",
      max_results: 3,
    });

    const bad = sanitizeRpcParams("talkTail", { count: "many" });
    assert.equal(bad.ok, false);
    assert.match(bad.ok === false ? bad.error : "", /'count' must be a number/);
  });

  test("nullable string params accept null (specRun task_id, catalog at)", () => {
    const res = sanitizeRpcParams("specRun", {
      feature_name: "auth",
      task_id: null,
    });
    assert.deepEqual(res.ok && res.params, {
      feature_name: "auth",
      task_id: null,
    });

    const str = sanitizeRpcParams("catalogWhy", {
      urn_or_path: "urn:kervan:artifact:x",
      at: "42",
    });
    assert.deepEqual(str.ok && str.params, {
      urn_or_path: "urn:kervan:artifact:x",
      at: "42",
    });

    const bad = sanitizeRpcParams("specRun", { feature_name: "a", task_id: 5 });
    assert.equal(bad.ok, false);
  });

  test("the frontend's real call shapes all pass", () => {
    // Samples mirrored from public/app.js panelRpc / slash-command sites.
    const shapes: Array<[string, unknown]> = [
      ["session.tokens", undefined],
      ["talkTail", { count: 100 }],
      ["searchHistory", { query: "q", max_results: 20 }],
      ["projectsList", undefined],
      ["projectsNew", { cwd: "/p", description: "d" }],
      ["switchModel", { model: "m" }],
      ["specNew", { feature_name: "f", workflow: "requirements" }],
      ["specShow", { feature_name: "f" }],
      ["specRun", { feature_name: "f", task_id: null }],
      ["specEdit", { feature_name: "f", phase: "requirements" }],
      ["gitCommit", { message: "msg" }],
      ["memoryAdd", { content: "c" }],
      ["memoryDelete", { id: "id" }],
      ["cronAdd", { name: "n", schedule: "* * * * *", prompt: "p" }],
      ["cronToggle", { id: "id" }],
      ["mcpRefresh", { server: "s" }],
      ["taskCreate", { description: "d", prompt: "p" }],
      ["taskStop", { task_id: "id" }],
      ["catalogWhy", { urn_or_path: "u", at: "9" }],
      ["catalogHistory", { urn_or_path: "u", limit: 100 }],
    ];
    for (const [m, raw] of shapes) {
      assert.equal(isRpcMethodAllowed(m), true, m);
      const res = sanitizeRpcParams(m, raw);
      assert.equal(res.ok, true, `${m}: ${res.ok ? "" : res.error}`);
    }
  });

  test("a forged cronAdd cannot repoint the schedule at another cwd", () => {
    // cwd is deliberately absent from the cronAdd schema (#468): the
    // browser never sends it, and dropping it pins schedules to the
    // session's own directory.
    const res = sanitizeRpcParams("cronAdd", {
      name: "n",
      schedule: "* * * * *",
      prompt: "p",
      cwd: "/attacker/dir",
    });
    assert.deepEqual(res.ok && res.params, {
      name: "n",
      schedule: "* * * * *",
      prompt: "p",
    });
  });

  test("methods outside the allowlist have no schema (fail closed)", () => {
    const res = sanitizeRpcParams("config.reload", {});
    assert.equal(res.ok, false);
    assert.match(res.ok === false ? res.error : "", /No param schema/);
  });

  test("the frontend sends taskStop with the daemon's task_id key", () => {
    // Param validation surfaced that the Tasks panel used to send {id},
    // which the daemon (TaskStopParams {task_id}) always rejected — the
    // Stop button had never worked. Keep the corrected shape pinned.
    const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
      ? path.resolve("gateways/web/public/app.js")
      : path.resolve("public/app.js");
    const code = fs.readFileSync(appPath, "utf-8");
    assert.match(code, /panelRpc\("taskStop", \{ task_id: id \}\)/);
    assert.doesNotMatch(code, /panelRpc\("taskStop", \{ id \}\)/);
  });
});
