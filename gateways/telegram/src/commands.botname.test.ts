// #1307 — Telegram group addressing: /model@botname parses as /model via the
// SHARED parser. The telegram surface must mirror shared TS + Rust
// parse_command parity exactly (kervan-web/tests/command_parity.rs): only a
// trailing @[a-z0-9_]+ suffix anchored at the end of the command token is
// stripped; anything else stays part of the command name.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { parseCommand as sharedParseCommand } from "kervan-ipc/gateway";
import { parseCommand } from "./commands.js";

describe("telegram @botname strip (#1307)", () => {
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

  // Review B2: the old local strip (/^(\/\S+)@[A-Za-z0-9_]+/, no end anchor)
  // diverged from shared/Rust semantics on these inputs. Expected values are
  // the shared parser's (Rust parity: dash/dot suffixes kept whole, only the
  // trailing anchored @[a-z0-9_]+ segment is removed).
  const divergent: Array<[string, string, string]> = [
    ["/model@bot-name x", "/model@bot-name", "x"],
    ["/model@bot.name x", "/model@bot.name", "x"],
    ["/model@bot! x", "/model@bot!", "x"],
    ["/model@bot@other x", "/model@bot", "x"],
  ];
  for (const [text, command, args] of divergent) {
    it(`keeps non-clean suffix whole: ${text}`, () => {
      assert.deepEqual(parseCommand(text), { command, args });
      // Parity pin: telegram must agree with the shared parser exactly.
      assert.deepEqual(parseCommand(text), sharedParseCommand(text));
    });
  }
});
