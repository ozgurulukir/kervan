import assert from "node:assert/strict";
import { describe, test } from "node:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { shutdownCommand } from "./cli/commands/system.js";
import { getSocketDir } from "./platform.js";
import { withSocketRoots } from "./socketTestSupport.js";
import type { CliContext } from "./cli/types.js";

describe("shutdownCommand unit test", () => {
  test("finds daemon pid asynchronously and shuts down safely", async () => {
    // Pin BOTH socket roots: shutdownCommand resolves getSocketDir() at
    // execution time, so without this seam a host-wide KERVAN_SOCKET_DIR
    // override sends the fixtures (and the command's scan) into a protected
    // machine-global directory instead of a throwaway one.
    const tempDir = fs.mkdtempSync(
      path.join(os.tmpdir(), "kervan-cli-system-"),
    );
    try {
      await withSocketRoots(tempDir, async () => {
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
    } finally {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });
});

describe("escalation wiring (#1192)", () => {
  test("validated daemon pid before any SIGKILL fallback", () => {
    const src = fs.readFileSync(
      fileURLToPath(new URL("./cli/commands/system.ts", import.meta.url)),
      "utf-8",
    );
    assert.match(src, /const daemonPid = stopPidForSocket\(ctx\.socketPath\);/);
    assert.match(src, /if \(daemonPid\) \{/);
  });
});
