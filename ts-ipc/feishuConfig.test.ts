import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { filterFeishuIds, parseFeishuAllowAnySender } from "./feishuConfig.js";

describe("Feishu config parsing (#1202)", () => {
  test("filters malformed id entries instead of widening the allowlist", () => {
    assert.deepStrictEqual(filterFeishuIds(["ou_1", "", 42, null]), ["ou_1"]);
    assert.deepStrictEqual(filterFeishuIds(undefined), []);
  });

  test("only literal boolean true opts in to any sender", () => {
    assert.equal(parseFeishuAllowAnySender(true), true);
    for (const value of [false, undefined, "true", 1, {}, []]) {
      assert.equal(parseFeishuAllowAnySender(value), false);
    }
  });
});
