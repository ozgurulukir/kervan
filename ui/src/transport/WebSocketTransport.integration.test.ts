import { createHash } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { Duplex } from "node:stream";
import { describe, expect, it } from "vitest";
import { CLOSE_TRUST_DENIED } from "./closeCodes";
import { WebSocketTransport } from "./WebSocketTransport";
import type { TransportCloseInfo, WireFrame } from "./types";

const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function frame(opcode: number, payload: Buffer): Buffer {
  return Buffer.concat([Buffer.from([0x80 | opcode, payload.length]), payload]);
}

function closeFrame(code: number, reason: string): Buffer {
  const head = Buffer.from([(code >> 8) & 0xff, code & 0xff]);
  return frame(0x8, Buffer.concat([head, Buffer.from(reason)]));
}

async function waitFor(check: () => boolean, timeoutMs = 3000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!check()) {
    if (Date.now() > deadline)
      throw new Error("timed out waiting for transport");
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
}

describe("WebSocketTransport over a real WebSocket", () => {
  it("receives parsed frames and parks on a terminal trust close", async () => {
    const sockets = new Set<Duplex>();
    const server: Server = createServer();
    server.on("upgrade", (request, socket, head) => {
      void head;
      sockets.add(socket);
      socket.on("close", () => sockets.delete(socket));
      const key = request.headers["sec-websocket-key"];
      if (typeof key !== "string") {
        socket.destroy();
        return;
      }
      const accept = createHash("sha1")
        .update(`${key}${WS_GUID}`)
        .digest("base64");
      socket.write(
        "HTTP/1.1 101 Switching Protocols\r\n" +
          "Upgrade: websocket\r\n" +
          "Connection: Upgrade\r\n" +
          `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
      );
      const init = Buffer.from(
        JSON.stringify({ type: "init", cwd: "/real" }),
        "utf8",
      );
      socket.write(frame(0x1, init));
      socket.once("data", () => socket.end());
      setTimeout(() => {
        if (!socket.destroyed) {
          socket.write(closeFrame(CLOSE_TRUST_DENIED, "trust-denied"));
        }
      }, 20);
    });
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", resolve);
    });
    try {
      const address = server.address();
      if (!address || typeof address === "string") {
        throw new Error("server did not bind a TCP port");
      }
      const frames: WireFrame[] = [];
      const closes: TransportCloseInfo[] = [];
      const transport = new WebSocketTransport({
        url: `ws://127.0.0.1:${address.port}/ws`,
        schedule: () => 0,
        cancel: () => {},
        onClose: (info) => closes.push(info),
      });
      transport.onFrame((received) => frames.push(received));
      transport.connect();
      await waitFor(() => transport.state === "parked");
      expect(frames).toEqual([{ type: "init", cwd: "/real" }]);
      expect(transport.terminalClose?.code).toBe(CLOSE_TRUST_DENIED);
      expect(transport.terminalClose?.label).toBe("Workspace trust denied");
      expect(closes.at(-1)?.terminal).toBe(true);
      transport.close();
    } finally {
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });
});
