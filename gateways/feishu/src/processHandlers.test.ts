import { readFileSync } from "node:fs";
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { installFeishuErrorHandlers } from "./processHandlers.js";

describe("Feishu process error handlers (#1202)", () => {
  test("delegates to the shared installer with Feishu's logger", () => {
    const seen: unknown[] = [];
    installFeishuErrorHandlers((logger) => {
      seen.push(logger);
    });
    assert.equal(seen.length, 1);
    assert.equal(typeof (seen[0] as { error?: unknown }).error, "function");
  });

  test("gateway wires the shared helper and drops hand-rolled handlers", () => {
    const source = readFileSync(
      new URL("./gateway.ts", import.meta.url),
      "utf8",
    );
    assert.match(source, /installFeishuErrorHandlers\(\)/);
    assert.doesNotMatch(source, /process\.on\("uncaughtException"/);
    assert.doesNotMatch(source, /process\.on\("unhandledRejection"/);
  });
});
