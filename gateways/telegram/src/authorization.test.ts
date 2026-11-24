import { strict as assert } from "node:assert";
import { describe, test } from "node:test";
import {
  isAllowedChat,
  isAllowedSender,
  isGroupChatId,
} from "./authorization.js";

describe("telegram authorization (#469)", () => {
  test("chat allowlist keeps the historical policy", () => {
    assert.equal(isAllowedChat(1, [1, 2]), true);
    assert.equal(isAllowedChat(3, [1, 2]), false);
    assert.equal(isAllowedChat(Number.NaN, [1]), false);
  });

  test("an empty sender list keeps the legacy chat-only policy", () => {
    assert.equal(isAllowedSender(undefined, []), true);
    assert.equal(isAllowedSender(42, []), true);
  });

  test("a configured sender list requires the sender id", () => {
    assert.equal(isAllowedSender(42, [42, 7]), true);
    assert.equal(isAllowedSender(43, [42, 7]), false);
    assert.equal(isAllowedSender(undefined, [42]), false);
    assert.equal(isAllowedSender(Number.NaN, [42]), false);
  });

  test("group chat ids are negative", () => {
    assert.equal(isGroupChatId(-1001234), true);
    assert.equal(isGroupChatId(42), false);
  });
});
