import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  handleDaemonDisconnect,
  parseCardActionLine,
  parseIncomingEventLine,
  sendPlainReply,
  sendReply,
} from "./gateway.js";

describe("feishu gateway chunk-send and consumer plumbing", () => {
  test("sendReply formats markdown and sends each chunk with markdown=true", async () => {
    const sent: Array<{ chatId: string; text: string; markdown?: boolean }> =
      [];
    const longText = Array.from(
      { length: 120 },
      (_, i) => `Line ${i}: **bold**`,
    ).join("\n");

    await sendReply("oc_chat1", longText, async (chatId, text, markdown) => {
      sent.push({ chatId, text, markdown });
    });

    assert.ok(sent.length >= 1);
    for (const chunk of sent) {
      assert.equal(chunk.chatId, "oc_chat1");
      assert.equal(chunk.markdown, true);
      assert.ok(chunk.text.length > 0);
    }
  });

  test("sendPlainReply splits long text and sends each chunk with markdown=false", async () => {
    const sent: Array<{ chatId: string; text: string; markdown?: boolean }> =
      [];
    const longText = "x".repeat(16000);

    await sendPlainReply(
      "oc_chat2",
      longText,
      async (chatId, text, markdown) => {
        sent.push({ chatId, text, markdown });
      },
    );

    assert.ok(
      sent.length >= 2,
      "expected multiple chunks for 16000-char message",
    );
    assert.equal(sent.map((c) => c.text).join(""), longText);
    for (const chunk of sent) {
      assert.equal(chunk.chatId, "oc_chat2");
      assert.equal(chunk.markdown, false);
    }
  });

  test("parseCardActionLine filters invalid JSON, unrecognized actions, and unallowlisted chats", () => {
    assert.equal(parseCardActionLine("{bad json", ["oc_ok"]), null);
    assert.equal(
      parseCardActionLine(JSON.stringify({ foo: "bar" }), ["oc_ok"]),
      null,
    );

    const cardPayload = (chatId: string) =>
      JSON.stringify({
        open_chat_id: chatId,
        action: { value: { perm_action: "allow" } },
      });

    assert.equal(parseCardActionLine(cardPayload("oc_evil"), ["oc_ok"]), null);
    assert.deepEqual(parseCardActionLine(cardPayload("oc_ok"), ["oc_ok"]), {
      chatId: "oc_ok",
      decision: "allow",
    });

    const userCardPayload = (userId: string) =>
      JSON.stringify({
        open_chat_id: "oc_ok",
        operator: { open_id: userId },
        action: { value: { perm_action: "allow" } },
      });
    assert.equal(
      parseCardActionLine(userCardPayload("ou_evil"), ["oc_ok"], ["ou_ok"]),
      null,
    );
    assert.deepEqual(
      parseCardActionLine(userCardPayload("ou_ok"), ["oc_ok"], ["ou_ok"]),
      {
        chatId: "oc_ok",
        decision: "allow",
        senderId: "ou_ok",
      },
    );
  });

  test("parseIncomingEventLine filters non-message events, self-messages, empty content, and unallowlisted chats", () => {
    const botId = "ou_bot";
    const allow = ["oc_ok"];

    assert.equal(parseIncomingEventLine("{not json", botId, allow), null);
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "other_event",
          chat_id: "oc_ok",
          content: "hi",
        }),
        botId,
        allow,
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: botId,
          chat_id: "oc_ok",
          content: "hi",
        }),
        botId,
        allow,
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_user",
          chat_id: "oc_ok",
          content: "   ",
        }),
        botId,
        allow,
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_user",
          chat_id: "oc_evil",
          content: "hello",
        }),
        botId,
        allow,
      ),
      null,
    );

    const valid = parseIncomingEventLine(
      JSON.stringify({
        type: "im.message.receive_v1",
        sender_id: "ou_user",
        chat_id: "oc_ok",
        content: "hello",
      }),
      botId,
      allow,
    );
    assert.equal(valid?.content, "hello");
    assert.equal(valid?.chat_id, "oc_ok");

    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_evil",
          chat_id: "oc_ok",
          content: "hello",
        }),
        botId,
        allow,
        ["ou_ok"],
      ),
      null,
    );
    const userValid = parseIncomingEventLine(
      JSON.stringify({
        type: "im.message.receive_v1",
        sender_id: "ou_ok",
        chat_id: "oc_ok",
        content: "hello",
      }),
      botId,
      allow,
      ["ou_ok"],
    );
    assert.equal(userValid?.content, "hello");
  });
});

describe("handleDaemonDisconnect", () => {
  test("logs operator-facing and tears down via cleanup", () => {
    const errors: string[] = [];
    let cleaned = false;
    handleDaemonDisconnect(
      { error: (message: string) => errors.push(message) },
      () => {
        cleaned = true;
      },
    );
    assert.equal(cleaned, true);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /Daemon connection lost/);
    assert.match(errors[0], /deploy\/systemd\/README\.md/);
  });
});

describe("DaemonBridge turn backstop (#599)", () => {
  test("a lost terminal event releases the slot instead of wedging the turn", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => ({}),
    };
    (bridge as any).turnWatchdogMs = 10;

    const submitted = bridge.submitMessage("oc_chat1", "hello");
    // No `result`/`error` event is emitted — the watchdog must unblock us.
    await assert.rejects(
      submitted,
      /timed out waiting for the daemon response/,
    );
    assert.equal((bridge as any).processing, false);
    assert.equal((bridge as any).turnWatchdog, null);
  });

  test("a terminal result event resolves the turn and clears the watchdog", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => ({}),
    };
    (bridge as any).turnWatchdogMs = 10_000;

    const submitted = bridge.submitMessage("oc_chat1", "hello");
    await new Promise((r) => setTimeout(r, 5));
    // Simulate the daemon's terminal stream/event.
    (bridge as any).handleStreamEvent({ type: "result" });
    await submitted;

    assert.equal((bridge as any).processing, false);
    assert.equal((bridge as any).turnWatchdog, null);
  });

  test("a rejected submit RPC releases the slot", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => {
        throw new Error("rpc unavailable");
      },
    };

    await assert.rejects(
      bridge.submitMessage("oc_chat1", "hello"),
      /rpc unavailable/,
    );

    assert.equal((bridge as any).processing, false);
    assert.equal((bridge as any).turnWatchdog, null);
    assert.equal((bridge as any).activeChat, null);
  });

  test("a previous turn's error does not leak into the next turn", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => ({}),
    };
    (bridge as any).turnWatchdogMs = 10_000;

    const first = bridge.submitMessage("oc_chat1", "one");
    await new Promise((r) => setTimeout(r, 5));
    (bridge as any).handleStreamEvent({ type: "error", message: "boom" });
    await assert.rejects(first, /boom/);

    const second = bridge.submitMessage("oc_chat1", "two");
    await new Promise((r) => setTimeout(r, 5));
    (bridge as any).handleStreamEvent({ type: "result" });
    assert.equal(await second, "");
  });
});
