import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { loadFeishuSenderPolicy, requireSenderPolicy } from "./senderPolicy.js";

describe("Feishu sender policy (#1202)", () => {
  test("empty allowlist without opt-in fails startup", () => {
    const policy = loadFeishuSenderPolicy(() => ({ feishu: {} }));
    assert.deepStrictEqual(policy, {
      allowedUserIds: [],
      allowAnySender: false,
    });
    assert.throws(() => requireSenderPolicy(policy), /allowAnySender=true/);
  });

  test("configured ids or explicit opt-in satisfy startup", () => {
    assert.doesNotThrow(() =>
      requireSenderPolicy({ allowedUserIds: ["ou_1"], allowAnySender: false }),
    );
    assert.doesNotThrow(() =>
      requireSenderPolicy({ allowedUserIds: [], allowAnySender: true }),
    );
  });

  test("an unreadable config fails closed", () => {
    const policy = loadFeishuSenderPolicy(() => {
      throw new Error("config unreadable");
    });
    assert.deepStrictEqual(policy, {
      allowedUserIds: [],
      allowAnySender: false,
    });
    assert.throws(() => requireSenderPolicy(policy), /allowedUserIds is empty/);
  });

  test("only literal boolean true loads as opt-in", () => {
    const policy = loadFeishuSenderPolicy(() => ({
      feishu: { allowedUserIds: [], allowAnySender: "true" as never },
    }));
    assert.equal(policy.allowAnySender, false);
  });
});
