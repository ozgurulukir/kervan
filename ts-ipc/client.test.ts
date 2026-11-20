import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { describe } from "node:test";
import { IpcClient } from "./client.js";
import { unixSocketTest } from "./socketTestSupport.js";

async function withServer(
  handler: (socket: net.Socket, request: Record<string, unknown>) => void,
  run: (socketPath: string, server: net.Server) => Promise<void>,
): Promise<void> {
  const directory = await mkdtemp(path.join(os.tmpdir(), "kervan-ipc-"));
  const socketPath = path.join(directory, "ipc.sock");
  const server = net.createServer((socket) => {
    let buffer = "";
    socket.on("data", (data) => {
      buffer += data.toString();
      let newline: number;
      while ((newline = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, newline);
        buffer = buffer.slice(newline + 1);
        if (line) handler(socket, JSON.parse(line));
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(socketPath, resolve));
  try {
    await run(socketPath, server);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
}

describe("IpcClient", () => {
  unixSocketTest(
    "correlates NDJSON responses and dispatches notifications",
    async () => {
      await withServer(
        (socket, request) => {
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              method: "event",
              params: { ok: true },
            }) + "\n",
          );
          const response =
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: request.params,
            }) + "\n";
          socket.write(response.slice(0, 10));
          setImmediate(() => socket.write(response.slice(10)));
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 500 });
          const notification = new Promise<unknown>((resolve) =>
            client.onNotification("event", resolve),
          );
          await client.connect(socketPath);
          assert.deepStrictEqual(await client.request("echo", { value: 42 }), {
            value: 42,
          });
          assert.deepStrictEqual(await notification, { ok: true });
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "times out requests and supports disabled timeout",
    async () => {
      await withServer(
        () => {},
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 20 });
          await client.connect(socketPath);
          await assert.rejects(client.request("slow"), /timed out after 20ms/);
          const pending = client.request("still-slow", undefined, 0);
          await new Promise((resolve) => setTimeout(resolve, 35));
          assert.equal(client.connected, true);
          const disconnected = assert.rejects(pending, /Client disconnected/);
          await client.disconnect();
          await disconnected;
        },
      );
    },
  );

  unixSocketTest(
    "reports remote close and clears connected state",
    async () => {
      await withServer(
        (socket) => {
          socket.destroy();
        },
        async (socketPath) => {
          const client = new IpcClient();
          const disconnected = new Promise<void>((resolve) =>
            client.onDisconnect(() => resolve()),
          );
          await client.connect(socketPath);
          client.notify("probe");
          await disconnected;
          assert.equal(client.connected, false);
        },
      );
    },
  );

  unixSocketTest("only invokes disconnect handlers once", async () => {
    await withServer(
      () => {},
      async (socketPath) => {
        const client = new IpcClient();
        let disconnects = 0;
        client.onDisconnect(() => {
          disconnects++;
        });
        await client.connect(socketPath);
        await client.disconnect();
        await new Promise((resolve) => setImmediate(resolve));
        assert.equal(disconnects, 1);
      },
    );
  });
});

describe("IpcClient connection hardening (#463)", () => {
  unixSocketTest(
    "rejects pending requests and drops the connection on an unbounded frame",
    async () => {
      const directory = await mkdtemp(path.join(os.tmpdir(), "kervan-ipc-"));
      const socketPath = path.join(directory, "ipc.sock");
      const server = net.createServer((socket) => {
        socket.on("error", () => {});
        socket.on("data", () => {
          // A peer that never emits a newline: one huge unframed blob.
          const blob = "x".repeat(64 * 1024);
          const send = () => {
            if (socket.destroyed) return;
            socket.write(blob);
            setImmediate(send);
          };
          send();
        });
      });
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      try {
        const client = new IpcClient({ requestTimeoutMs: 0 });
        await client.connect(socketPath);
        await assert.rejects(
          () => client.request("anything"),
          (err: Error) => /Protocol error/.test(err.message),
          "an unbounded frame must reject the pending request",
        );
        assert.equal(client.connected, false, "connection must be destroyed");
      } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()));
        await rm(directory, { recursive: true, force: true });
      }
    },
  );

  unixSocketTest(
    "a late close from a replaced socket does not kill the new connection",
    async () => {
      const directory = await mkdtemp(path.join(os.tmpdir(), "kervan-ipc-"));
      const pathA = path.join(directory, "a.sock");
      const pathB = path.join(directory, "b.sock");
      let connB: net.Socket | null = null;
      const connAHolder: { socket: net.Socket | null } = { socket: null };
      const serverA = net.createServer((socket) => {
        socket.on("error", () => {});
        connAHolder.socket = socket;
        socket.on("data", () => {}); // hold the connection open
      });
      const serverB = net.createServer((socket) => {
        socket.on("error", () => {});
        connB = socket;
        socket.on("data", (chunk) => {
          const request = JSON.parse(chunk.toString());
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: { ok: true },
            }) + "\n",
          );
        });
      });
      await new Promise<void>((resolve) => serverA.listen(pathA, resolve));
      await new Promise<void>((resolve) => serverB.listen(pathB, resolve));
      try {
        const client = new IpcClient({ requestTimeoutMs: 5000 });
        await client.connect(pathA);
        let disconnects = 0;
        client.onDisconnect(() => {
          disconnects++;
        });
        // Reconnect to B without disconnecting from A: the old socket is
        // replaced. Then destroy A server-side — a late close on the stale
        // generation (#463).
        await client.connect(pathB);
        await new Promise<void>((resolve) => {
          const waitForB = () => {
            if (connB) return resolve();
            setImmediate(waitForB);
          };
          waitForB();
        });
        // Destroy A's connection server-side — a late close on the stale
        // generation (#463). The listening server stays open until cleanup.
        const a = connAHolder.socket;
        if (!a) throw new Error("server A never saw the connection");
        a.destroy();
        await new Promise<void>((resolve) => serverA.close(() => resolve()));
        await new Promise((resolve) => setImmediate(resolve));
        await new Promise((resolve) => setImmediate(resolve));
        assert.equal(disconnects, 0, "stale close must not fire handlers");
        assert.equal(client.connected, true, "new connection stays healthy");
        const result = await client.request<{ ok: boolean }>("ping");
        assert.equal(result.ok, true);
        await client.disconnect();
      } finally {
        await new Promise<void>((resolve) => serverB.close(() => resolve()));
        await rm(directory, { recursive: true, force: true });
      }
    },
  );

  unixSocketTest(
    "the reassembly buffer resets on reconnect so stale framing cannot corrupt the next peer",
    async () => {
      const directory = await mkdtemp(path.join(os.tmpdir(), "kervan-ipc-"));
      const pathA = path.join(directory, "a.sock");
      const pathB = path.join(directory, "b.sock");
      const serverA = net.createServer((socket) => {
        socket.on("error", () => {});
        // Partial frame, never terminated — the old defect carried this into
        // the next peer's framing (#463).
        socket.on("connection", () => {});
        socket.write('{"jsonrpc":"2.0","id":999,"result":{"evil":');
      });
      const serverB = net.createServer((socket) => {
        socket.on("error", () => {});
        socket.on("data", (chunk) => {
          const request = JSON.parse(chunk.toString());
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: { clean: true },
            }) + "\n",
          );
        });
      });
      await new Promise<void>((resolve) => serverA.listen(pathA, resolve));
      await new Promise<void>((resolve) => serverB.listen(pathB, resolve));
      try {
        const client = new IpcClient({ requestTimeoutMs: 2000 });
        await client.connect(pathA);
        await client.connect(pathB);
        const result = await client.request<{ clean: boolean }>("ping");
        assert.equal(result.clean, true, "framing must be pristine on B");
        await client.disconnect();
      } finally {
        await new Promise<void>((resolve) => serverA.close(() => resolve()));
        await new Promise<void>((resolve) => serverB.close(() => resolve()));
        await rm(directory, { recursive: true, force: true });
      }
    },
  );

  unixSocketTest(
    "preserves multibyte UTF-8 characters split across chunk boundaries (#539)",
    async () => {
      await withServer(
        (socket, request) => {
          // Multibyte string (Chinese + emojis): "你好世界 🚀🎉"
          const payload =
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: { text: "你好世界 🚀🎉" },
            }) + "\n";
          const buf = Buffer.from(payload, "utf-8");
          // Split mid-multibyte sequence
          const mid = 42;
          socket.write(buf.subarray(0, mid));
          setTimeout(() => socket.write(buf.subarray(mid)), 10);
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 1000 });
          await client.connect(socketPath);
          const result = await client.request<{ text: string }>("ping");
          assert.equal(result.text, "你好世界 🚀🎉");
          await client.disconnect();
        },
      );
    },
  );
});
