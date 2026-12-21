import type { TransportStateListener } from "./types";

export interface WebSocketLike {
  readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((event: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onclose: ((event: { code?: number; reason?: string }) => void) | null;
  onerror: ((event: unknown) => void) | null;
}

export type WebSocketFactory = (url: string) => WebSocketLike;

export interface WebSocketTransportOptions {
  /** WebSocket URL, or a factory re-evaluated on every reconnect. */
  url: string | (() => string);
  createSocket?: WebSocketFactory;
  schedule?: (callback: () => void, delayMs: number) => unknown;
  cancel?: (handle: unknown) => void;
  random?: () => number;
  onStateChange?: TransportStateListener;
  onClose?: (info: import("./types").TransportCloseInfo) => void;
}

export function defaultSocketFactory(url: string): WebSocketLike {
  if (typeof WebSocket === "undefined") {
    throw new Error(
      "Cannot connect because WebSocket is unavailable. To fix, run in a browser or inject createSocket.",
    );
  }
  return new WebSocket(url) as unknown as WebSocketLike;
}
