import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { describe } from "node:test";
import { IpcClient, IpcRpcError, MAX_FRAME_BYTES } from "./client.js";
import { unixSocketTest } from "./socketTestSupport.js";

/** Write a frame in byte-exact pieces so each arrives as its own `data` event. */
function writeChunks(socket: net.Socket, buf: Buffer, cuts: number[]): void {
  let start = 0;
  const pieces: Buffer[] = [];
  for (const cut of cuts) {
    pieces.push(buf.subarray(start, cut));
    start = cut;
  }
  pieces.push(buf.subarray(start));
  pieces.forEach((piece, i) => {
    setTimeout(() => socket.write(piece), i * 10);
  });
}

/** Build a JSON-RPC response frame whose `result.text` is the given raw bytes. */
function textResponseFrame(id: unknown, textBytes: Buffer): Buffer {
  const head = Buffer.from(
    `{"jsonrpc":"2.0","id":${JSON.stringify(id)},"result":{"text":"`,
    "utf-8",
  );
  const tail = Buffer.from('"}}\n', "utf-8");
  return Buffer.concat([head, textBytes, tail]);
}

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
    "rejects a daemon error response as an IpcRpcError carrying code and data",
    async () => {
      await withServer(
        (socket, request) => {
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              error: {
                code: -32002,
                message: "session busy: cannot switch model",
                data: { current_model: "hy4-flash", session_id: "s1" },
              },
            }) + "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 500 });
          await client.connect(socketPath);
          await assert.rejects(
            client.request("switchModel"),
            (err: unknown) => {
              assert.ok(
                err instanceof IpcRpcError,
                `expected IpcRpcError, got ${String(err)}`,
              );
              assert.equal(err.code, -32002);
              assert.deepEqual(err.data, {
                current_model: "hy4-flash",
                session_id: "s1",
              });
              return true;
            },
          );
          await client.disconnect();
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

describe("IpcClient server-initiated frames (#554)", () => {
  unixSocketTest(
    "answers a frame carrying both id and method with -32601",
    async () => {
      let resolveReply: (msg: Record<string, any>) => void = () => {};
      const reply = new Promise<Record<string, any>>((resolve) => {
        resolveReply = resolve;
      });
      await withServer(
        (socket, message) => {
          if ("error" in message) {
            resolveReply(message);
            return;
          }
          // First frame from the client: send a server→client request frame.
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 99,
              method: "server/ask",
              params: {},
            }) + "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient();
          await client.connect(socketPath);
          client.notify("ping"); // triggers the server to emit the request frame
          const msg = await Promise.race([
            reply,
            new Promise<never>((_, reject) =>
              setTimeout(() => reject(new Error("no -32601 reply")), 1000),
            ),
          ]);
          assert.equal(msg.jsonrpc, "2.0");
          assert.equal(msg.id, 99);
          assert.equal(msg.error.code, -32601);
          assert.match(msg.error.message, /server\/ask/);
          await client.disconnect();
        },
      );
    },
  );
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
    "preserves a 3-byte character split across chunk boundaries (#539)",
    async () => {
      await withServer(
        (socket, request) => {
          const text = Buffer.from("你好世界 🚀🎉", "utf-8");
          const buf = textResponseFrame(request.id, text);
          // The 42-byte head ends on the opening quote; byte 42 is 你's lead
          // byte E4. Cut at 43 so chunk 1 ends on E4 and chunk 2 starts on
          // the continuation bytes BD A0 — both halves are invalid UTF-8 on
          // their own and per-chunk toString() corrupts them.
          writeChunks(socket, buf, [43]);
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

  unixSocketTest(
    "reassembles a 4-byte emoji split across three chunks (#539)",
    async () => {
      await withServer(
        (socket, request) => {
          const text = Buffer.from("你好世界 🚀🎉", "utf-8");
          const buf = textResponseFrame(request.id, text);
          // The rocket 🚀 (F0 9F 9A 80) starts after "你好世界 " (13 bytes).
          // Cut after each of its first three bytes so no chunk holds a
          // complete codepoint.
          const rocketStart = 42 + Buffer.byteLength("你好世界 ", "utf-8");
          writeChunks(socket, buf, [
            rocketStart + 1,
            rocketStart + 2,
            rocketStart + 3,
          ]);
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

  unixSocketTest(
    "recovers after an invalid byte split before a multibyte char (#539)",
    async () => {
      await withServer(
        (socket, request) => {
          // "ok " + lone invalid byte 0xFF + 你 (E4 BD A0). The invalid byte
          // must become U+FFFD without corrupting the following character,
          // even when that character is itself split across chunks.
          const text = Buffer.concat([
            Buffer.from("ok ", "utf-8"),
            Buffer.from([0xff]),
            Buffer.from("你", "utf-8"),
          ]);
          const buf = textResponseFrame(request.id, text);
          const invalidEnd = 42 + Buffer.byteLength("ok ", "utf-8") + 1;
          writeChunks(socket, buf, [invalidEnd, invalidEnd + 1]);
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 1000 });
          await client.connect(socketPath);
          const result = await client.request<{ text: string }>("ping");
          assert.equal(result.text, "ok \uFFFD你");
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "serializes async notification handlers per method in arrival order (#677/#678)",
    async () => {
      await withServer(
        (socket, request) => {
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              method: "stream/event",
              params: { seq: 1 },
            }) +
              "\n" +
              JSON.stringify({
                jsonrpc: "2.0",
                method: "stream/event",
                params: { seq: 2 },
              }) +
              "\n" +
              JSON.stringify({
                jsonrpc: "2.0",
                method: "stream/event",
                params: { seq: 3 },
              }) +
              "\n" +
              JSON.stringify({
                jsonrpc: "2.0",
                id: request.id,
                result: { ok: true },
              }) +
              "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient();
          const log: string[] = [];
          let done!: () => void;
          const finished = new Promise<void>((r) => {
            done = r;
          });

          client.onNotification("stream/event", async (params) => {
            const { seq } = params as { seq: number };
            log.push(`start:${seq}`);
            await new Promise((r) => setTimeout(r, seq === 1 ? 20 : 5));
            log.push(`end:${seq}`);
            if (seq === 2) throw new Error("boom");
            if (seq === 3) done();
          });

          await client.connect(socketPath);
          await client.request("trigger");
          await finished;
          assert.deepEqual(log, [
            "start:1",
            "end:1",
            "start:2",
            "end:2",
            "start:3",
            "end:3",
          ]);
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "ignores valid non-object JSON frames without crashing (#752)",
    async () => {
      await withServer(
        (socket, request) => {
          socket.write('null\ntrue\n123\n"hello"\n[1,2,3]\n');
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: { ok: true },
            }) + "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 500 });
          await client.connect(socketPath);
          const result = await client.request("ping");
          assert.deepStrictEqual(result, { ok: true });
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "connect() rejects pending requests on replaced socket and skips disconnectHandlers on failed initial connect (#752)",
    async () => {
      const client = new IpcClient({ requestTimeoutMs: 5_000 });
      let disconnectCalls = 0;
      client.onDisconnect(() => {
        disconnectCalls++;
      });

      const missingPath = path.join(
        os.tmpdir(),
        `kervan-nonexistent-${process.pid}-${Date.now()}.sock`,
      );
      await assert.rejects(client.connect(missingPath));
      // Allow any close event from the failed socket to fire.
      await new Promise((r) => setTimeout(r, 30));
      assert.equal(
        disconnectCalls,
        0,
        "failed initial connect must not fire disconnectHandlers",
      );

      await withServer(
        (_socket, _request) => {
          // Intentionally never reply to the first request.
        },
        async (socketPath) => {
          await client.connect(socketPath);
          const pending = client.request("hang", undefined, 30_000);
          const pendingRejected = assert.rejects(
            pending,
            /Connection replaced/,
          );
          // Replace the socket by reconnecting before the request settles.
          await client.connect(socketPath);
          await pendingRejected;
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "request() cleans up pendingRequests and timer if serialization or write throws (#752)",
    async () => {
      await withServer(
        () => {},
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 30_000 });
          await client.connect(socketPath);

          // Circular structure causes JSON.stringify to throw before registering.
          const circular: Record<string, unknown> = {};
          circular.self = circular;
          await assert.rejects(client.request("bad", circular), TypeError);
          assert.equal(
            (client as unknown as { pendingRequests: Map<unknown, unknown> })
              .pendingRequests.size,
            0,
          );

          // Simulate socket.write throwing synchronously.
          const sock = (
            client as unknown as { socket: { write: () => boolean } }
          ).socket;
          const origWrite = sock.write;
          sock.write = () => {
            throw new Error("write boom");
          };
          try {
            await assert.rejects(client.request("failWrite"), /write boom/);
            assert.equal(
              (client as unknown as { pendingRequests: Map<unknown, unknown> })
                .pendingRequests.size,
              0,
            );
          } finally {
            sock.write = origWrite;
          }

          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "flushNotifications() awaits queued async notification handlers (#752)",
    async () => {
      await withServer(
        (socket, request) => {
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              method: "stream/event",
              params: { type: "result" },
            }) + "\n",
          );
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: { ok: true },
            }) + "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 500 });
          let handlerCompleted = false;
          client.onNotification("stream/event", async () => {
            await new Promise((r) => setTimeout(r, 25));
            handlerCompleted = true;
          });
          await client.connect(socketPath);
          await client.request("submitMessage");
          assert.equal(handlerCompleted, false);
          await client.flushNotifications("stream/event");
          assert.equal(handlerCompleted, true);
          await client.disconnect();
        },
      );
    },
  );
});

describe("IpcClient NDJSON frame cap parity (#1190)", () => {
  /** 3 UTF-8 bytes per UTF-16 code unit: a byte cap cannot be a length cap. */
  const cjk = Buffer.from("汉", "utf8");

  unixSocketTest(
    "rejects an oversized terminated frame counted in UTF-8 bytes",
    async () => {
      await withServer(
        (socket) => {
          socket.on("error", () => {});
          const head = Buffer.from(
            '{"jsonrpc":"2.0","id":1,"result":{"text":"',
            "utf8",
          );
          const tail = Buffer.from('"}}\n', "utf8");
          const pad = "汉".repeat(
            Math.ceil(
              (MAX_FRAME_BYTES - head.length - tail.length + 1) / cjk.length,
            ),
          );
          // One valid, newline-terminated JSON frame: UTF-16 length stays
          // below the cap while its UTF-8 bytes exceed it.
          socket.write(Buffer.concat([head, Buffer.from(pad, "utf8"), tail]));
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 0 });
          await client.connect(socketPath);
          await assert.rejects(
            () => client.request("oversized"),
            (err: Error) => /Protocol error/.test(err.message),
            "an oversized terminated frame must never be dispatched",
          );
          assert.equal(client.connected, false, "connection must be destroyed");
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "rejects an unterminated multibyte stream past the byte cap",
    async () => {
      await withServer(
        (socket) => {
          socket.on("error", () => {});
          const piece = Buffer.from("汉".repeat(1024), "utf8");
          const pieces = Math.floor(MAX_FRAME_BYTES / piece.length) + 1;
          for (let i = 0; i < pieces; i += 1) socket.write(piece);
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 0 });
          await client.connect(socketPath);
          await assert.rejects(
            () => client.request("unterminated"),
            (err: Error) => /Protocol error/.test(err.message),
            "byte count, not UTF-16 length, must trip the residual cap",
          );
          assert.equal(client.connected, false, "connection must be destroyed");
          await client.disconnect();
        },
      );
    },
  );

  unixSocketTest(
    "refuses oversized outbound request and notification before writing",
    async () => {
      const received: Record<string, unknown>[] = [];
      await withServer(
        (socket, request) => {
          received.push(request);
          socket.write(
            JSON.stringify({
              jsonrpc: "2.0",
              id: request.id,
              result: request.params,
            }) + "\n",
          );
        },
        async (socketPath) => {
          const client = new IpcClient({ requestTimeoutMs: 500 });
          await client.connect(socketPath);
          const data = "x".repeat(MAX_FRAME_BYTES);
          await assert.rejects(
            client.request("bulk", { data }),
            /Frame exceeds the \d+-byte IPC cap/,
          );
          assert.throws(
            () => client.notify("bulk", { data }),
            /Frame exceeds the \d+-byte IPC cap/,
          );
          assert.deepStrictEqual(
            received,
            [],
            "no oversized frame was emitted",
          );
          assert.equal(
            (client as unknown as { pendingRequests: Map<unknown, unknown> })
              .pendingRequests.size,
            0,
            "a refused request must not stay pending",
          );
          assert.deepStrictEqual(await client.request("echo", { ok: true }), {
            ok: true,
          });
          await client.disconnect();
        },
      );
    },
  );
});
