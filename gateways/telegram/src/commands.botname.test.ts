// #1307 — Telegram group addressing: /model@botname parses as /model via the
// SHARED parser. The telegram surface must mirror shared TS + Rust
// parse_command parity exactly (kervan-web/tests/command_parity.rs): only a
// trailing @[a-z0-9_]+ suffix anchored at the end of the command token is
// stripped; anything else stays part of the command name.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { parseCommand as sharedParseCommand } from "kervan-ipc/gateway";
import {
  extractBotMention,
  isCommandForOtherBot,
  parseCommand,
} from "./commands.js";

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

describe("telegram @botname filter (#1316, #1331)", () => {
  it("extractBotMention returns the lowercased suffix or null", () => {
    assert.equal(extractBotMention("/model@other_bot gpt-oss"), "other_bot");
    assert.equal(extractBotMention("/MODEL@Kervan_Bot"), "kervan_bot");
    assert.equal(extractBotMention("/model@bot@other x"), "other");
    assert.equal(extractBotMention("/model gpt-oss"), null);
    assert.equal(extractBotMention("/model@"), null);
    assert.equal(extractBotMention("/model@bot-x"), null);
    assert.equal(extractBotMention("/@other_bot"), null);
    assert.equal(extractBotMention("  /model@other_bot"), null);
    assert.equal(extractBotMention("hello @other_bot"), null);
  });

  it("ignores commands addressed to another bot and allows own or bare commands", () => {
    assert.equal(
      isCommandForOtherBot("/model@other_bot gpt-oss", "kervan_bot"),
      true,
    );
    assert.equal(
      isCommandForOtherBot("/model@KERVAN_BOT gpt-oss", "kervan_bot"),
      false,
    );
    assert.equal(
      isCommandForOtherBot("/model@kervan_bot", "KERVAN_BOT"),
      false,
    );
    assert.equal(isCommandForOtherBot("/model gpt-oss", "kervan_bot"), false);
    assert.equal(
      isCommandForOtherBot("/model@other_bot gpt-oss", undefined),
      true,
    );
    assert.equal(
      isCommandForOtherBot("/model@kervan_bot", undefined),
      true,
      "unknown own username must fail closed even for a plausible own mention",
    );
    assert.equal(
      isCommandForOtherBot("/model gpt-oss", undefined),
      false,
      "unsuffixed commands keep working when the bot username is unknown",
    );
    assert.equal(
      isCommandForOtherBot("/model@other_bot", ""),
      true,
      "an empty own username also fails closed",
    );
    assert.equal(isCommandForOtherBot("hello world", "kervan_bot"), false);
  });
});
