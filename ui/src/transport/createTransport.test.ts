import { afterEach, describe, expect, it } from "vitest";
import {
  createTransport,
  defaultWebSocketUrl,
  isTauriRuntime,
} from "./createTransport";
import { GatewayProtocolTransport } from "./gatewayProtocol";
import { WebSocketTransport } from "./WebSocketTransport";

function stubWindow(descriptor: Record<string, unknown>): void {
  (globalThis as Record<string, unknown>).window = descriptor;
}

afterEach(() => {
  delete (globalThis as Record<string, unknown>).window;
});

describe("createTransport", () => {
  it("selects the gateway-protocol transport inside the desktop webview", () => {
    stubWindow({ __TAURI_INTERNALS__: {} });
    expect(isTauriRuntime()).toBe(true);
    // Panels speak the gateway dialect, so the desktop singleton wears
    // the protocol translation over the raw Tauri bridge.
    expect(createTransport()).toBeInstanceOf(GatewayProtocolTransport);
  });

  it("selects WebSocketTransport in a plain browser with the /ws default", () => {
    stubWindow({
      location: { protocol: "http:", host: "localhost:4321" },
    });
    expect(isTauriRuntime()).toBe(false);
    expect(defaultWebSocketUrl()).toBe("ws://localhost:4321/ws");
    expect(createTransport()).toBeInstanceOf(WebSocketTransport);
    expect(
      createTransport({ webSocketUrl: "ws://example.test/custom" }),
    ).toBeInstanceOf(WebSocketTransport);
  });

  it("uses wss on https pages", () => {
    stubWindow({
      location: { protocol: "https:", host: "kervan.example" },
    });
    expect(defaultWebSocketUrl()).toBe("wss://kervan.example/ws");
  });
});
