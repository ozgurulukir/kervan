// #1307 — feishu gateway goes through the shared tokenizer + help renderer.
import { after, describe, it } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  dispatchCommand,
  formatHelp,
  isRegisteredCommand,
  parseCommand,
  setGatewayInfo,
  type CommandContext,
} from "./commands.js";

// A real log file with numbered lines makes /gateway logs <n> observable:
// the handler returns the LAST n lines, so a quoted "3" that tokenizes
// correctly (parseInt("3") === 3) yields exactly 3 lines, while the old
// whitespace split (parseInt('"3"') === NaN -> default 10) yields all 10.
// That makes the tokenizer behavior discriminating, not just output text.
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-feishu-test-"));
const logFile = path.join(tmpDir, "kervan-feishu.log");
fs.writeFileSync(
  logFile,
  Array.from({ length: 10 }, (_, i) => `line-${i + 1}`).join("\n") + "\n",
);
after(() => fs.rmSync(tmpDir, { recursive: true, force: true }));

setGatewayInfo({
  pid: 4242,
  startTime: Date.now(),
  logFile,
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

  it("quoted logs arg tokenizes to 3 (not the NaN->10 default)", async () => {
    // tokenizeArgs: ['logs', '3'] -> parseInt -> 3 -> last 3 lines.
    // Old split(/\s+/): ['logs', '"3"'] -> parseInt NaN -> n=10 -> all lines.
    const out = await dispatch('/gateway logs "3"');
    assert.match(out ?? "", /Last 3 log lines/);
    assert.match(out ?? "", /line-8/);
    assert.doesNotMatch(out ?? "", /line-1\n/);
  });

  it("quoted subcommand with a space is ONE token (usage listing)", async () => {
    // tokenizeArgs: ['a b'] — one unknown subcommand -> usage listing.
    // Old split: ['"a', 'b"'] — sub '"a' also lands on the listing, so the
    // discriminating part is the logs case above; this pins the fallback.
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
