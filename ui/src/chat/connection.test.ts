import { describe, expect, it } from "vitest";
import { createWebSocketConnection, websocketUrlFor } from "./connection";
import type { WebSocketLike } from "../transport/socket";

class FakeSocket implements WebSocketLike {
  readyState = 0;
  readonly sent: string[] = [];
  onopen: ((event: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event: { code?: number; reason?: string }) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  constructor(readonly url: string) {}
  send(data: string) {
    this.sent.push(data);
  }
  close() {
    this.readyState = 3;
  }
  open() {
    this.readyState = 1;
    this.onopen?.({});
  }
  message(data: unknown) {
    this.onmessage?.({ data });
  }
  drop(code?: number, reason?: string) {
    this.readyState = 3;
    this.onclose?.({ code, reason });
  }
}

describe("websocket connection handle", () => {
  it("builds gateway URLs per tab kind", () => {
    const loc = { protocol: "https:", host: "example.test" };
    expect(websocketUrlFor("__default__", loc)).toBe("wss://example.test/ws");
    expect(websocketUrlFor("__home__", loc)).toBe(
      "wss://example.test/ws?session=home",
    );
    expect(
      websocketUrlFor("/work dir", { protocol: "http:", host: "h:1" }),
    ).toBe("ws://h:1/ws?cwd=%2Fwork+dir");
  });

  it("routes frames/state/close through Transport", () => {
    const sockets: FakeSocket[] = [];
    const states: string[] = [];
    const closes: unknown[] = [];
    const connection = createWebSocketConnection("/w", {
      createSocket: (url) => {
        const socket = new FakeSocket(url);
        sockets.push(socket);
        return socket;
      },
      random: () => 0.5,
      onClose: (info) => closes.push(info),
    });
    const frames: unknown[] = [];
    connection.transport.onFrame((frame) => frames.push(frame));
    connection.onStateChange((state) => states.push(state));
    expect(connection.isOpen()).toBe(false);
    connection.transport.connect();
    const socket = sockets[0]!;
    expect(socket.url).toContain("cwd=%2Fw");
    socket.open();
    expect(connection.isOpen()).toBe(true);
    connection.transport.send(JSON.stringify({ action: "abort" }));
    expect(socket.sent).toEqual(['{"action":"abort"}']);
    socket.message(JSON.stringify({ type: "init", data: {} }));
    expect(frames).toEqual([{ type: "init", data: {} }]);
    connection.transport.close();
    expect(connection.isOpen()).toBe(false);
    expect(states).toContain("open");
    expect(closes).toEqual([]);
  });
});
