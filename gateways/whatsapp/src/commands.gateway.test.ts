// #1307 — whatsapp gateway goes through the shared tokenizer + help renderer.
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
  logFile: "/nonexistent/kervan-whatsapp.log",
  name: "WhatsApp",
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
    jid: "123@s.whatsapp.net",
    sock: {},
  } as unknown as CommandContext;
}

async function dispatch(text: string): Promise<string | null> {
  return dispatchCommand(makeCtx(text, mockIpc()));
}

describe("whatsapp handleGateway tokenizer (#1307)", () => {
  it("bare /gateway defaults to status", async () => {
    const out = await dispatch("/gateway");
    assert.match(out ?? "", /WhatsApp Gateway/);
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

describe("whatsapp help renders from the shared registry (#1307)", () => {
  it("matches a CANONICAL_COMMAND_REGISTRY entry", () => {
    assert.match(formatHelp(), /\/projects/);
  });

  it("lists surface-only /gateway (ungrouped section)", () => {
    assert.match(formatHelp(), /\/gateway/);
  });

  it("parseCommand strips @bot suffix (shared parser parity)", () => {
    assert.deepEqual(parseCommand("/model@whatsbot gpt-oss"), {
      name: "/model",
      args: "gpt-oss",
    });
    assert.equal(isRegisteredCommand("/model"), true);
  });
});
