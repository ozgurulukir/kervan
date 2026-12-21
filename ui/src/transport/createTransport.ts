import { WebSocketTransport } from "./WebSocketTransport";
import { TauriTransport, type TauriTransportOptions } from "./tauriTransport";
import type { Transport } from "./types";

/** True inside the Tauri webview, where `__TAURI_INTERNALS__` is injected. */
export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in (window as unknown as Record<string, unknown>)
  );
}

/** Same-origin `/ws` endpoint of `kervan-web` (see `WS_PATH` there). */
export function defaultWebSocketUrl(): string {
  if (typeof window === "undefined") {
    throw new Error(
      "Cannot derive the WebSocket URL because window is unavailable. To fix, pass webSocketUrl explicitly.",
    );
  }
  const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
  return `${protocol}//${window.location.host}/ws`;
}

export interface CreateTransportOptions {
  tauri?: TauriTransportOptions;
  webSocketUrl?: string;
}

/**
 * The one selection point (#1240): desktop webview gets `TauriTransport`
 * over direct daemon IPC; every browser surface gets `WebSocketTransport`.
 * Callers above this seam never learn which runtime they are in.
 */
export function createTransport(
  options: CreateTransportOptions = {},
): Transport {
  if (isTauriRuntime()) {
    return new TauriTransport(options.tauri);
  }
  return new WebSocketTransport({
    url: options.webSocketUrl ?? defaultWebSocketUrl(),
  });
}
