import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { isAllowedChat, isAllowedSender } from "./authorization.js";

describe("Feishu inbound authorization", () => {
  test("allows an exact configured chat id", () => {
    assert.equal(isAllowedChat("chat-a", ["chat-a"]), true);
  });

  test("rejects unknown, empty, and injection-like chat ids", () => {
    const allowed = ["chat-a"];
    assert.equal(isAllowedChat("chat-b", allowed), false);
    assert.equal(isAllowedChat("", allowed), false);
    assert.equal(isAllowedChat("chat-a\nchat-b", allowed), false);
    assert.equal(isAllowedChat("   ", ["   "]), false);
  });

  test("denies every sender when no allowlist or opt-in is configured (#1202)", () => {
    assert.equal(isAllowedSender("ou_user", []), false);
    assert.equal(isAllowedSender("ou_user", undefined), false);
    assert.equal(isAllowedSender(undefined, undefined, true), false);
  });

  test("an explicit opt-in accepts only well-formed sender ids (#1202)", () => {
    assert.equal(isAllowedSender("ou_user", [], true), true);
    // An explicit allowlist wins over the opt-in (#1202 review).
    assert.equal(isAllowedSender("ou_user", ["someone-else"], true), false);
    assert.equal(isAllowedSender("ou_attacker", ["ou_admin"], true), false);
    assert.equal(isAllowedSender("ou_user\nother", [], true), false);
    assert.equal(isAllowedSender("   ", [], true), false);
  });

  test("configured allowlist still restricts senders", () => {
    assert.equal(isAllowedSender("ou_user", ["ou_user"]), true);
    assert.equal(isAllowedSender("ou_evil", ["ou_user"]), false);
  });
});
