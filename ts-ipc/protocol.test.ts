import { describe, it } from "node:test";
import { unixSocketTest } from "./socketTestSupport.js";
import * as assert from "node:assert";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import * as net from "node:net";
import { fileURLToPath } from "node:url";
import {
  ALL_IPC_METHODS,
  isIpcMethod,
  IpcClient,
  JSONRPC_APP_ERROR,
  JSONRPC_PROJECT_ERROR,
  JSONRPC_SESSION_BUSY,
  JSONRPC_SESSION_MUTATION_BUSY,
} from "./index.js";

describe("IPC Protocol Contract & Schema Parity", () => {
  it("application error-code constants mirror kervan-core/src/ipc/protocol.rs", () => {
    const protocolPath = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../kervan-core/src/ipc/protocol.rs",
    );
    assert.ok(
      fs.existsSync(protocolPath),
      `protocol.rs must exist at ${protocolPath}`,
    );
    const protocolSource = fs.readFileSync(protocolPath, "utf-8");
    const rustValues = new Map<string, number>();
    const regex = /pub const (JSONRPC_[A-Z_]+): i32 = (-?\d+);/g;
    let match: RegExpExecArray | null;
    while ((match = regex.exec(protocolSource)) !== null) {
      rustValues.set(match[1], Number(match[2]));
    }
    assert.ok(
      rustValues.size >= 9,
      `Expected at least 9 JSONRPC_ constants in protocol.rs, parsed ${rustValues.size} — parser drift suspected`,
    );
    const mirrored: Record<string, number> = {
      JSONRPC_APP_ERROR,
      JSONRPC_SESSION_BUSY,
      JSONRPC_SESSION_MUTATION_BUSY,
      JSONRPC_PROJECT_ERROR,
    };
    for (const [name, tsValue] of Object.entries(mirrored)) {
      const rustValue = rustValues.get(name);
      assert.notStrictEqual(
        rustValue,
        undefined,
        `${name} must be defined in kervan-core/src/ipc/protocol.rs`,
      );
      assert.strictEqual(
        tsValue,
        rustValue,
        `${name} drifted: TypeScript ${tsValue} vs Rust ${rustValue}`,
      );
    }
  });

  it("ALL_IPC_METHODS holds distinct RPC methods above a parser-sanity floor", () => {
    const unique = new Set(ALL_IPC_METHODS);
    assert.strictEqual(
      unique.size,
      ALL_IPC_METHODS.length,
      `All method names must be unique (array holds ${ALL_IPC_METHODS.length})`,
    );
    assert.ok(
      ALL_IPC_METHODS.length >= 100,
      `ALL_IPC_METHODS must hold at least 100 methods, found ${ALL_IPC_METHODS.length} — registration or parser drift suspected`,
    );
  });

  it("isIpcMethod guard validates valid and invalid methods correctly", () => {
    assert.strictEqual(isIpcMethod("listTools"), true);
    assert.strictEqual(isIpcMethod("gitCommit"), true);
    assert.strictEqual(isIpcMethod("session.tokens"), true);
    assert.strictEqual(isIpcMethod("telemetry.setEnabled"), true);
    assert.strictEqual(isIpcMethod("catalogWatch"), true);
    assert.strictEqual(isIpcMethod("catalogCheckpoint"), true);
    assert.strictEqual(isIpcMethod("catalogHistory"), true);
    assert.strictEqual(isIpcMethod("catalogWhy"), true);
    assert.strictEqual(isIpcMethod("catalogFleetStatus"), true);
    assert.strictEqual(isIpcMethod("catalogSubscribe"), true);
    assert.strictEqual(isIpcMethod("catalogUnsubscribe"), true);
    assert.strictEqual(isIpcMethod("unifiedSearch"), true);
    assert.strictEqual(isIpcMethod("meshStatus"), true);
    assert.strictEqual(isIpcMethod("meshPeers"), true);
    assert.strictEqual(isIpcMethod("mailboxList"), true);
    assert.strictEqual(isIpcMethod("mailboxHealth"), true);
    assert.strictEqual(isIpcMethod("sessionsList"), true);
    assert.strictEqual(isIpcMethod("health"), true);
    assert.strictEqual(isIpcMethod("wakeAdd"), true);
    assert.strictEqual(isIpcMethod("wakeStatus"), true);
    assert.strictEqual(isIpcMethod("projectsRemove"), true);
    assert.strictEqual(isIpcMethod("unknownMethod"), false);
    assert.strictEqual(isIpcMethod(""), false);
  });

  it("Parity with Rust: ALL_IPC_METHODS matches router.rs ClientMethod definitions", () => {
    // fileURLToPath, not .pathname: on Windows pathname is "/C:/..." which
    // path.resolve turns into a bogus "C:\C:\..." drive-prefixed path.
    const routerPath = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "../kervan-core/src/ipc/router.rs",
    );
    assert.ok(
      fs.existsSync(routerPath),
      `router.rs must exist at ${routerPath}`,
    );
    const routerSource = fs.readFileSync(routerPath, "utf-8");

    // Extract all serde rename method names from ClientMethod enum
    const regex = /#\[serde\(rename = "([^"]+)"[^)]*\)\]/g;
    const rustMethods: string[] = [];
    let match: RegExpExecArray | null;
    while ((match = regex.exec(routerSource)) !== null) {
      rustMethods.push(match[1]);
    }

    assert.ok(
      rustMethods.length >= 100,
      `Expected at least 100 serde rename attributes in ClientMethod, found ${rustMethods.length} — parser drift suspected`,
    );
    assert.strictEqual(
      rustMethods.length,
      ALL_IPC_METHODS.length,
      `Method count mismatch: router.rs parses ${rustMethods.length} serde renames while ALL_IPC_METHODS holds ${ALL_IPC_METHODS.length}`,
    );

    const rustSet = new Set(rustMethods);
    const tsSet = new Set(ALL_IPC_METHODS);

    const missingInTs = rustMethods.filter((m) => !tsSet.has(m as never));
    const missingInRust = ALL_IPC_METHODS.filter((m) => !rustSet.has(m));

    assert.deepStrictEqual(
      missingInTs,
      [],
      `Methods defined in Rust router.rs but missing in TypeScript protocol: ${missingInTs.join(", ")}`,
    );
    assert.deepStrictEqual(
      missingInRust,
      [],
      `Methods defined in TypeScript protocol but missing in Rust router.rs: ${missingInRust.join(", ")}`,
    );
  });

  unixSocketTest(
    "IpcClient.call() sends correct JSON-RPC and receives typed result",
    async () => {
      // Temp dir, not cwd: AF_UNIX paths cap at ~108 bytes and a deep
      // worktree path turns listen() into EINVAL.
      const socketPath = path.join(
        os.tmpdir(),
        `test-protocol-${Date.now()}-${Math.random().toString(36).slice(2, 6)}.sock`,
      );

      let receivedRequest: Record<string, unknown> | null = null;
      const server = net.createServer((socket) => {
        let buf = "";
        socket.on("data", (chunk) => {
          buf += chunk.toString("utf-8");
          const idx = buf.indexOf("\n");
          if (idx !== -1) {
            const line = buf.slice(0, idx).trim();
            receivedRequest = JSON.parse(line);
            const response = {
              jsonrpc: "2.0",
              id: (receivedRequest as { id: number }).id,
              result: {
                tools: [
                  { name: "bash", description: "Run command", type: "builtin" },
                ],
                count: 1,
              },
            };
            socket.write(JSON.stringify(response) + "\n");
          }
        });
      });

      await new Promise<void>((resolve) => server.listen(socketPath, resolve));

      try {
        const client = new IpcClient({ requestTimeoutMs: 5000 });
        await client.connect(socketPath);

        const result = await client.call("listTools");

        assert.strictEqual(result.count, 1);
        assert.strictEqual(result.tools[0].name, "bash");
        assert.strictEqual(result.tools[0].type, "builtin");

        assert.ok(receivedRequest);
        assert.strictEqual(
          (receivedRequest as { method: string }).method,
          "listTools",
        );

        await client.disconnect();
      } finally {
        server.close();
        if (fs.existsSync(socketPath)) {
          fs.unlinkSync(socketPath);
        }
      }
    },
  );

  unixSocketTest(
    "IpcClient.call() with params sends payload correctly",
    async () => {
      const socketPath = path.join(
        os.tmpdir(),
        `test-protocol-params-${Date.now()}-${Math.random().toString(36).slice(2, 6)}.sock`,
      );

      let receivedPayload: unknown = null;
      const server = net.createServer((socket) => {
        let buf = "";
        socket.on("data", (chunk) => {
          buf += chunk.toString("utf-8");
          const idx = buf.indexOf("\n");
          if (idx !== -1) {
            const line = buf.slice(0, idx).trim();
            const req = JSON.parse(line);
            receivedPayload = req.params;
            const response = {
              jsonrpc: "2.0",
              id: req.id,
              result: { hash: "abc1234", message: req.params.message },
            };
            socket.write(JSON.stringify(response) + "\n");
          }
        });
      });

      await new Promise<void>((resolve) => server.listen(socketPath, resolve));

      try {
        const client = new IpcClient({ requestTimeoutMs: 5000 });
        await client.connect(socketPath);

        const result = await client.call("gitCommit", {
          message: "feat: types",
        });

        assert.strictEqual(result.hash, "abc1234");
        assert.strictEqual(result.message, "feat: types");
        assert.deepStrictEqual(receivedPayload, { message: "feat: types" });

        await client.disconnect();
      } finally {
        server.close();
        if (fs.existsSync(socketPath)) {
          fs.unlinkSync(socketPath);
        }
      }
    },
  );
});
