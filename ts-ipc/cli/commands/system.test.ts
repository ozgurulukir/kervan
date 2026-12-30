import assert from "node:assert/strict";
import { describe, it } from "node:test";

import type { ConfigSetResult } from "../../protocol/payloads.js";
import type { CliContext } from "../types.js";
import { configCommand } from "./system.js";

const ANSI = /\u001b\[[0-9;]*m/g;

async function runConfigSet(
  args: string,
  response: ConfigSetResult,
): Promise<string[]> {
  const lines: string[] = [];
  const ctx = {
    client: {
      request: async (method: string, params?: unknown) => {
        assert.equal(method, "config.set");
        assert.equal((params as { key: string }).key, "mcp_max_restarts");
        return response;
      },
    },
    rl: { prompt: () => {} },
  } as unknown as CliContext;
  const original = console.log;
  console.log = (...parts: unknown[]) => lines.push(parts.join(" "));
  try {
    await configCommand.execute(args, ctx);
  } finally {
    console.log = original;
  }
  return lines.map((line) => line.replace(ANSI, ""));
}

describe("/config set (#1375)", () => {
  it("warns about non-reloadable MCP specs returned by the daemon", async () => {
    const lines = await runConfigSet("set mcp_max_restarts 7", {
      success: true,
      key: "mcp_max_restarts",
      value: 7,
      non_reloadable_ignored: [
        "mcp server 'ws' (transport 'websocket' not supported)",
      ],
    });
    assert.equal(lines.length, 3);
    assert.match(lines[0], /Configuration updated/);
    assert.match(lines[1], /Ignored \(requires daemon restart\)/);
    assert.match(lines[1], /transport 'websocket' not supported/);
  });

  it("prints only the update line when every spec reconciled", async () => {
    const lines = await runConfigSet("set mcp_max_restarts 7", {
      success: true,
      key: "mcp_max_restarts",
      value: 7,
    });
    assert.equal(lines.length, 2);
    assert.doesNotMatch(lines.join("\n"), /Ignored/);
  });
});
