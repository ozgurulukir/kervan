// #1307 — feishu gateway goes through the shared tokenizer + help renderer.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  dispatchCommand,
  formatHelp,
  isRegisteredCommand,
  parseCommand,
  setGatewayInfo,
  type CommandContext,
} from "./commands.js";

setGatewayInfo({
  pid: 4242,
  startTime: Date.now(),
  logFile: "/nonexistent/kervan-feishu.log",
  name: "Feishu",
});

function mockIpc() {
  return {
    connected: true,
    async request<T>(method: string, _params?: unknown): Promise<T> {
      void method;
      return {} as T;
    },
  };
}

function makeCtx(args: string, ipcClient: unknown): CommandContext {
  return {
    ipcClient,
    control: {},
    args,
    sender: "tester",
    chatId: "test-chat",
    sendReply: async () => {},
  } as unknown as CommandContext;
}

async function dispatch(text: string): Promise<string | null> {
  const parsed = parseCommand(text);
  assert.ok(parsed, `parseCommand failed for ${text}`);
  return dispatchCommand(parsed, makeCtx(text, mockIpc()));
}

describe("feishu handleGateway tokenizer (#1307)", () => {
  it("bare /gateway defaults to status", async () => {
    const out = await dispatch("/gateway");
    assert.match(out ?? "", /Feishu Gateway/);
  });

  it("ping subcommand", async () => {
    const out = await dispatch("/gateway ping");
    assert.match(out ?? "", /pong/);
  });

  it("quoted logs arg is one token (logs path, not usage listing)", async () => {
    const out = await dispatch('/gateway logs "3"');
    assert.match(out ?? "", /Log file not found/);
  });

  it("unknown quoted subcommand falls to the usage listing", async () => {
    const out = await dispatch('/gateway "a b"');
    assert.match(out ?? "", /Gateway Commands/);
  });
});

describe("feishu help renders from the shared registry (#1307)", () => {
  it("matches a CANONICAL_COMMAND_REGISTRY entry", () => {
    assert.match(formatHelp(), /\/projects/);
  });

  it("lists surface-only /gateway (ungrouped section)", () => {
    assert.match(formatHelp(), /\/gateway/);
  });

  it("parseCommand strips @bot suffix (shared parser parity)", () => {
    assert.deepEqual(parseCommand("/model@feishubot gpt-oss"), {
      name: "/model",
      args: "gpt-oss",
    });
    assert.equal(isRegisteredCommand("/model"), true);
  });
});
