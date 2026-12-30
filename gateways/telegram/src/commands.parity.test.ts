import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { CANONICAL_COMMAND_REGISTRY } from "kervan-ipc/gateway";
import {
  COMMAND_REGISTRY,
  SURFACE_ONLY_COMMAND_KEYS,
  SURFACE_USAGE_OVERRIDE_KEYS,
  isRegisteredCommand,
} from "./commands.js";
import { createCommandHandlers } from "./handlers.js";

/** Minimal IPC double: records calls, replies by method. */
function mockIpcClient(respond: (method: string) => unknown) {
  const calls: Array<{ method: string; params: unknown }> = [];
  return {
    calls,
    connected: true,
    async request<T>(method: string, params?: unknown): Promise<T> {
      calls.push({ method, params });
      return respond(method) as T;
    },
  };
}

function buildHandlers(
  ipc: ReturnType<typeof mockIpcClient>,
  botUsername: string | undefined,
) {
  return createCommandHandlers({
    ipcClient: ipc as never,
    control: ipc as never,
    daemonInfo: {
      pid: 1,
      session_id: "s",
      cwd: "/tmp",
      socket: "/tmp/kervan.sock",
      started_at: new Date().toISOString(),
    },
    botUsername,
    sessionState: { resumed: false, messageCount: 0, sessionId: "s" },
    daemonConnector: { reconnectCount: 0, lastConnectAt: null } as never,
    sendDocument: async () => {},
    quitGateway: () => {},
  });
}

describe("Telegram registry parity with the canonical gateway SDK", () => {
  it("exposes every canonical command", () => {
    for (const cmd of Object.keys(CANONICAL_COMMAND_REGISTRY)) {
      assert.ok(
        cmd in COMMAND_REGISTRY,
        `${cmd} missing from Telegram registry`,
      );
      assert.equal(isRegisteredCommand(cmd), true, `${cmd} not recognized`);
    }
  });

  it("keeps canonical descriptions and only allowlisted usage overrides", () => {
    for (const [cmd, canonical] of Object.entries(CANONICAL_COMMAND_REGISTRY)) {
      const local = COMMAND_REGISTRY[cmd];
      assert.equal(
        local.description,
        canonical.description,
        `${cmd} description drifted from canonical`,
      );
      if (!SURFACE_USAGE_OVERRIDE_KEYS.has(cmd)) {
        assert.equal(
          local.usage,
          canonical.usage,
          `${cmd} usage drifted from canonical`,
        );
      }
    }
  });

  it("declares surface-only commands explicitly", () => {
    const canonical = new Set(Object.keys(CANONICAL_COMMAND_REGISTRY));
    const extras = Object.keys(COMMAND_REGISTRY).filter(
      (c) => !canonical.has(c),
    );
    assert.deepEqual(new Set(extras), SURFACE_ONLY_COMMAND_KEYS);
  });

  it("wires a handler for every registered command (no silent drops)", () => {
    const handlers = buildHandlers(
      mockIpcClient(() => ({})),
      "testbot",
    );
    for (const cmd of Object.keys(COMMAND_REGISTRY)) {
      assert.equal(typeof handlers[cmd], "function", `${cmd} has no handler`);
    }
  });
});

describe("Telegram shared commands delegate to the bridge", () => {
  it("/help renders the canonical command set as Telegram HTML", async () => {
    const handlers = buildHandlers(
      mockIpcClient(() => ({})),
      "testbot",
    );
    const out = await handlers["/help"]("", 1);
    assert.match(out, /<b>Available Commands<\/b>/);
    for (const cmd of [
      "/wake",
      "/mesh",
      "/team",
      "/catalog",
      "/session",
      "/config",
      "/trust",
    ]) {
      assert.match(out, new RegExp(cmd.replace("/", "\\/")));
    }
  });

  it("/rate still records the rating via evolution.rateTrajectory", async () => {
    const ipc = mockIpcClient(() => ({}));
    const out = await buildHandlers(ipc, "testbot")["/rate"]("Good", 1);
    assert.equal(ipc.calls[0].method, "evolution.rateTrajectory");
    assert.deepEqual(ipc.calls[0].params, { rating: "good" });
    assert.match(out, /good/);
  });

  it("/search still queries searchHistory and renders results", async () => {
    const ipc = mockIpcClient(() => ({
      results: [
        {
          snippet: "indexed probe content",
          timestamp: "2026-09-09T10:00:12Z",
          session_id: "s-9",
          cwd: "/tmp/proj",
        },
      ],
      count: 1,
    }));
    const out = await buildHandlers(ipc, "testbot")["/search"]("probe", 1);
    assert.equal(ipc.calls[0].method, "searchHistory");
    assert.match(out, /indexed probe content/);
  });

  it("/mcp refresh delegates to the bridge's mcpRefresh RPC", async () => {
    const ipc = mockIpcClient(() => ({ servers: [], count: 0 }));
    await buildHandlers(ipc, "testbot")["/mcp"]("refresh", 1);
    assert.equal(ipc.calls[0].method, "mcpRefresh");
  });

  it("/status avoids @undefined when the bot username is unknown (#1373)", async () => {
    const out = await buildHandlers(
      mockIpcClient(() => ({})),
      undefined,
    )["/status"]("", 1);
    assert.equal(out.includes("@undefined"), false);
    assert.match(out, /Bot      \(username unavailable\)/);
  });
});
