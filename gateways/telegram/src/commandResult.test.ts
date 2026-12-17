import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { sendCommandResult } from "./commandResult.js";

describe("sendCommandResult (#1202)", () => {
  test("sends balanced capped HTML chunks for long command results", async () => {
    const sent: Array<{ chatId: number; text: string; parseMode?: unknown }> =
      [];
    await sendCommandResult(
      7,
      `<b>${"x".repeat(120)}</b>`,
      async (chatId, text, options) => {
        sent.push({ chatId, text, parseMode: options?.parse_mode });
      },
      30,
    );
    assert.ok(sent.length > 1);
    for (const row of sent) {
      assert.equal(row.chatId, 7);
      assert.equal(row.parseMode, "HTML");
      assert.ok(row.text.length <= 30);
      assert.equal(
        (row.text.match(/<b>/g) ?? []).length,
        (row.text.match(/<\/b>/g) ?? []).length,
      );
    }
  });

  test("falls back per chunk when Telegram rejects a parse-mode send", async () => {
    const sent: Array<{ text: string; parseMode?: unknown }> = [];
    await sendCommandResult(
      8,
      `<b>${"y".repeat(60)}</b>`,
      async (_chatId, text, options) => {
        sent.push({ text, parseMode: options?.parse_mode });
        if (options?.parse_mode === "HTML") throw new Error("bad tag");
      },
      25,
    );
    assert.ok(sent.length > 1);
    assert.ok(sent.some((row) => row.parseMode === undefined));
    assert.equal(
      sent
        .filter((r) => r.parseMode === undefined)
        .map((r) => r.text)
        .join(""),
      "y".repeat(60),
    );
  });

  test("sanitizes smuggled markup before splitting", async () => {
    const sent: string[] = [];
    await sendCommandResult(9, '<a href="x">spoof</a>', async (_id, text) => {
      sent.push(text);
    });
    assert.equal(sent.length, 1);
    assert.doesNotMatch(sent[0], /<a /);
    assert.match(sent[0], /spoof/);
  });
});
