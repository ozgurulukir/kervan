// #1307 — Telegram group addressing: /model@botname parses as /model.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { parseCommand, stripBotSuffix } from "./commands.js";

describe("telegram @botname strip (#1307)", () => {
  it("stripBotSuffix removes the @suffix from the command token", () => {
    assert.equal(stripBotSuffix("/model@kervan_bot"), "/model");
    assert.equal(stripBotSuffix("/model@kervan_bot gpt-oss"), "/model gpt-oss");
    assert.equal(stripBotSuffix("/model"), "/model");
  });

  it("parseCommand resolves /model@botname to /model with args intact", () => {
    assert.deepEqual(parseCommand("/model@kervan_bot gpt-oss"), {
      command: "/model",
      args: "gpt-oss",
    });
    assert.deepEqual(parseCommand("/model@kervan_bot"), {
      command: "/model",
      args: "",
    });
  });

  it("a bare @ suffix is not stripped (no botname chars)", () => {
    assert.deepEqual(parseCommand("/model@ gpt-oss"), {
      command: "/model@",
      args: "gpt-oss",
    });
  });
});
