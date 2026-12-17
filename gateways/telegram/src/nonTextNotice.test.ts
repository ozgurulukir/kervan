import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { handleNonTextMessage } from "./nonTextNotice.js";

describe("non-text Telegram outcomes (#1202)", () => {
  test("voice notes get a user notice and an operator log", async () => {
    const sent: string[] = [];
    const logs: string[] = [];
    const handled = await handleNonTextMessage(
      { voice: { file_id: "v1" } },
      42,
      async (_chatId, text) => {
        sent.push(text);
      },
      (line) => logs.push(line),
    );
    assert.equal(handled, true);
    assert.match(sent[0], /Voice notes are not supported/);
    assert.match(logs[0], /Voice note in chat 42/);
  });

  test("video notes and audio are explicit too", async () => {
    for (const msg of [{ video_note: {} }, { audio: {} }]) {
      const sent: string[] = [];
      const handled = await handleNonTextMessage(msg, 1, async (_id, text) => {
        sent.push(text);
      });
      assert.equal(handled, true);
      assert.match(sent[0], /not supported/);
    }
  });

  test("other non-text payloads are logged, never silently returned", async () => {
    const logs: string[] = [];
    let sends = 0;
    const handled = await handleNonTextMessage(
      { text: undefined },
      5,
      async () => {
        sends++;
      },
      (line) => logs.push(line),
    );
    assert.equal(handled, false);
    assert.equal(sends, 0);
    assert.match(logs[0], /Ignoring non-text Telegram message in chat 5/);
  });
});
