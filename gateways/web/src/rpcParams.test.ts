import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {
  RPC_PARAM_SCHEMAS,
  RPC_STRING_LIMITS,
  sanitizeRpcParams,
} from "./rpcParams.js";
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

    const wrongType = sanitizeRpcParams("catalogWhy", { urn_or_path: 42 });
    assert.equal(wrongType.ok, false);
    assert.match(
      wrongType.ok === false ? wrongType.error : "",
      /'urn_or_path' must be a string/,
    );

    const empty = sanitizeRpcParams("catalogWhy", { urn_or_path: "  " });
    assert.equal(empty.ok, false);
  });

  test("non-object params are rejected for object-schema methods", () => {
    for (const raw of [undefined, null, "string", 42, ["array"]]) {
      const res = sanitizeRpcParams("catalogWhy", raw);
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

  test("nullable string params accept null (catalog at)", () => {
    const str = sanitizeRpcParams("catalogWhy", {
      urn_or_path: "urn:kervan:artifact:x",
      at: "42",
    });
    assert.deepEqual(str.ok && str.params, {
      urn_or_path: "urn:kervan:artifact:x",
      at: "42",
    });

    const bad = sanitizeRpcParams("catalogWhy", { urn_or_path: "u", at: 5 });
    assert.equal(bad.ok, false);
  });

  test("the frontend's real call shapes all pass", () => {
    // Samples mirrored from public/app.js panelRpc / slash-command sites.
    const shapes: Array<[string, unknown]> = [
      ["session.tokens", undefined],
      ["talkTail", { count: 100 }],
      ["searchHistory", { query: "q", max_results: 20 }],
      ["projectsList", undefined],
      ["switchModel", { model: "m" }],
      ["mcpRefresh", { server: "s" }],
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

  test("durable-state mutators are rejected by the allowlist and the schema map", () => {
    for (const m of [
      "cronAdd",
      "cronToggle",
      "cronRemove",
      "taskCreate",
      "specRun",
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
      const res = sanitizeRpcParams(m, {});
      assert.equal(res.ok, false, m);
      assert.match(res.ok === false ? res.error : "", /No param schema/, m);
    }
  });

  test("no remaining passthrough schema accepts a cwd", () => {
    const schemaPath = fs.existsSync(
      path.resolve("gateways/web/src/rpcParams.ts"),
    )
      ? path.resolve("gateways/web/src/rpcParams.ts")
      : path.resolve("src/rpcParams.ts");
    const code = fs.readFileSync(schemaPath, "utf-8");
    assert.doesNotMatch(code, /\bcwd\s*:/);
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
    const panelsPath = fs.existsSync(
      path.resolve("gateways/web/public/panels.js"),
    )
      ? path.resolve("gateways/web/public/panels.js")
      : path.resolve("public/panels.js");
    const code = fs.readFileSync(panelsPath, "utf-8");
    assert.match(code, /panelRpc\("taskStop", \{ task_id: id \}\)/);
    assert.doesNotMatch(code, /panelRpc\("taskStop", \{ id \}\)/);
  });

  test("string ceilings refuse limit+1 and forward at-limit values", () => {
    // #1200: unbounded strings in a browser RPC reached the daemon (and its
    // logs). Every schema field gets its ceiling from the same exported table
    // the schema is built from, so a new field cannot silently skip the check.
    const methods: Record<string, string> = {
      query: "searchHistory",
      model: "switchModel",
      server: "mcpRefresh",
      task_id: "taskStop",
      urn_or_path: "catalogWhy",
      at: "catalogWhy",
    };
    const paramsFor = (field: string, value: string) =>
      field === "at"
        ? { urn_or_path: "urn:kervan:artifact:x", at: value }
        : { [field]: value };
    for (const [field, limit] of Object.entries(RPC_STRING_LIMITS)) {
      const method = methods[field];
      assert.ok(method, `${field} has a method mapping`);
      const raw = paramsFor(field, "x".repeat(limit));
      const atLimit = sanitizeRpcParams(method, raw);
      assert.equal(atLimit.ok, true, `${field} at its limit`);
      assert.deepEqual(atLimit.ok && atLimit.params, raw, field);
      const over = sanitizeRpcParams(
        method,
        paramsFor(field, "x".repeat(limit + 1)),
      );
      assert.equal(over.ok, false, `${field} over its limit`);
      assert.match(
        over.ok === false ? over.error : "",
        new RegExp(`'${field}' exceeds ${limit} characters`),
      );
    }

    // Derive the covered fields from the schema, not from the table: a new
    // string field with a literal `max` would otherwise skip this test.
    const schemaFields = new Set<string>();
    for (const fields of Object.values(RPC_PARAM_SCHEMAS)) {
      if (!fields) continue;
      for (const [field, spec] of Object.entries(fields)) {
        if (
          spec.kind === "string" ||
          spec.kind === "string?" ||
          spec.kind === "stringOrNull"
        ) {
          schemaFields.add(field);
          assert.equal(
            spec.max,
            RPC_STRING_LIMITS[field as keyof typeof RPC_STRING_LIMITS],
            `${field} must take its ceiling from the shared table`,
          );
        }
      }
    }
    assert.deepEqual(
      [...schemaFields].sort(),
      Object.keys(RPC_STRING_LIMITS).sort(),
    );
  });

  test("nullable stringOrNull still accepts null at the ceiling", () => {
    // `at` is the one optional nullable field: null is valid even though a
    // string of exactly RPC_STRING_LIMITS.at characters is the upper bound.
    const raw = { urn_or_path: "urn:kervan:artifact:x", at: null };
    const res = sanitizeRpcParams("catalogHistory", raw);
    assert.deepEqual(res.ok && res.params, raw);
    const over = sanitizeRpcParams("catalogHistory", {
      ...raw,
      at: "x".repeat(RPC_STRING_LIMITS.at + 1),
    });
    assert.equal(over.ok, false);
    assert.match(
      over.ok === false ? over.error : "",
      /'at' exceeds 128 characters/,
    );
  });
});
