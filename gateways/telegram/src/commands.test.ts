import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  COMMAND_REGISTRY,
  isRegisteredCommand,
  parseCommand,
  toTelegramMenuCommands,
  formatStatus,
  formatStart,
} from "./commands.js";
import { isAllowedChat } from "./authorization.js";

describe("Telegram command authorization boundary", () => {
  test("parses only registered slash commands", () => {
    assert.deepEqual(parseCommand("/status now"), {
      command: "/status",
      args: "now",
    });
    assert.equal(isRegisteredCommand("/status"), true);
    assert.equal(isRegisteredCommand("/status; rm -rf /"), false);
    assert.equal(isRegisteredCommand("status"), false);
  });

  test("allows configured chats and rejects unauthorized ids", () => {
    assert.equal(isAllowedChat(42, [42]), true);
    assert.equal(isAllowedChat(7, [42]), false);
    assert.equal(isAllowedChat(Number.NaN, [42]), false);
  });
});

describe("Telegram command menu", () => {
  test("every menu description fits the setMyCommands 32-char cap", () => {
    const menu = toTelegramMenuCommands(COMMAND_REGISTRY);
    assert.ok(menu.length >= 40);
    for (const { command, description } of menu) {
      const len = [...description].length;
      assert.ok(
        len >= 1 && len <= 32,
        `${command} description is ${len} chars: "${description}"`,
      );
    }
  });

  test("truncates long canonical descriptions only at the API boundary", () => {
    const menu = toTelegramMenuCommands({
      "/long": { description: "A".repeat(60) },
    });
    assert.equal([...menu[0].description].length, 32);
    assert.equal(COMMAND_REGISTRY["/trust"].description.length > 32, true);
  });
});

describe("Telegram-flavored status and welcome", () => {
  const daemonInfo = { pid: 1, session_id: "s", cwd: "/tmp" };
  const sessionState = { resumed: false, messageCount: 0, sessionId: "s" };

  test("status includes bot identity and reconnect metrics", () => {
    const out = formatStatus(daemonInfo, "testbot", sessionState, {
      reconnectCount: 2,
      lastConnectAt: new Date("2026-01-01T00:00:00Z"),
    });
    assert.equal(
      out,
      "⛵ Kervan Status\n\n" +
        "Daemon   pid=1\n" +
        "Session  s\n" +
        "CWD      /tmp\n" +
        "Bot      @testbot\n\n" +
        "Reconnects 2\n" +
        "Last connect 2026-01-01T00:00:00.000Z\n\n" +
        "🆕 New session",
    );
  });

  test("status renders a safe Bot line when getMe omits username (#1373)", () => {
    for (const unknown of [undefined, ""]) {
      const out = formatStatus(daemonInfo, unknown, sessionState);
      assert.equal(out.includes("@undefined"), false);
      assert.match(out, /Bot      \(username unavailable\)/);
      assert.match(out, /Daemon   pid=1/);
      assert.match(out, /🆕 New session/);
    }
  });

  test("welcome is bound to the requesting chat id", () => {
    const out = formatStart(daemonInfo, 42, sessionState);
    assert.match(out, /Your chat ID: 42/);
    assert.match(out, /Send me any message to chat with Kervan/);
  });
});
