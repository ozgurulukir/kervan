import assert from "node:assert/strict";
import { describe, test } from "node:test";
import * as fs from "node:fs";
import * as path from "node:path";
import { shutdownCommand } from "./cli/commands/system.js";
import { getSocketDir } from "./platform.js";
import type { CliContext } from "./cli/types.js";

describe("shutdownCommand unit test", () => {
  test("finds daemon pid asynchronously and shuts down safely", async () => {
    // Resolve through the same seam shutdownCommand uses so the fixture
    // lands where the command actually looks, even under a
    // KERVAN_SOCKET_DIR override (hermetic per AGENTS.md).
    const socketDir = getSocketDir();
    await fs.promises.mkdir(socketDir, { recursive: true });

    const targetSocket = "/tmp/test-kervan-shutdown.sock";
    const testMetaFile = path.join(socketDir, "test-shutdown-target.json");
    const dummyMetaFile = path.join(socketDir, "test-shutdown-other.json");

    const testPid = 999999;

    await fs.promises.writeFile(
      testMetaFile,
      JSON.stringify({ socket: targetSocket, pid: testPid }),
    );
    await fs.promises.writeFile(
      dummyMetaFile,
      JSON.stringify({ socket: "/tmp/other.sock", pid: 888888 }),
    );

    let shutdownCalled = false;
    let disconnected = false;

    const mockCtx: Partial<CliContext> = {
      socketPath: targetSocket,
      client: {
        call: async (method: string) => {
          if (method === "shutdown") shutdownCalled = true;
        },
        disconnect: async () => {
          disconnected = true;
        },
      } as any,
      control: {
        close: async () => {},
      } as any,
    };

    const originalExit = process.exit;
    let exitCode: number | undefined;
    (process as any).exit = (code?: number) => {
      exitCode = code;
    };

    try {
      await shutdownCommand.execute("", mockCtx as CliContext);

      assert.strictEqual(shutdownCalled, true);
      assert.strictEqual(disconnected, true);
      assert.strictEqual(exitCode, 0);
    } finally {
      process.exit = originalExit;
      await fs.promises.unlink(testMetaFile).catch(() => {});
      await fs.promises.unlink(dummyMetaFile).catch(() => {});
    }
  });
});
