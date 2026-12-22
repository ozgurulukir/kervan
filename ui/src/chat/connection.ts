/**
 * Transport-backed connection handle for the chat controller.
 *
 * Only this module knows how a browser URL is built; chat modules see the
 * `Transport` abstraction from #1236 (no direct WebSocket globals in views).
 */
import { WebSocketTransport } from "../transport/WebSocketTransport";
import { hintFor, labelFor } from "../transport/closeCodes";
import type { StatefulTransport } from "../transport/rawRequester";
import type {
  WebSocketTransportOptions,
  WebSocketLike,
} from "../transport/socket";
import type { ConnectionHandle } from "./types";
import type { TransportCloseInfo, TransportState } from "../transport/types";

export interface LocationParts {
  protocol: string;
  host: string;
}

export interface WebSocketConnectionOptions extends Omit<
  WebSocketTransportOptions,
  "url" | "onClose"
> {
  url?: string | (() => string);
  location?: LocationParts;
  onClose?: (info: TransportCloseInfo) => void;
}

/** Build the gateway socket URL for a workspace tab. */
export function websocketUrlFor(cwd: string, location?: LocationParts): string {
  const loc =
    location ??
    (typeof window !== "undefined"
      ? (window.location as unknown as LocationParts)
      : { protocol: "http:", host: "127.0.0.1:8080" });
  const params = new URLSearchParams();
  if (cwd === "__home__") params.set("session", "home");
  else if (cwd !== "__default__") params.set("cwd", cwd);
  const query = params.toString();
  const scheme = loc.protocol === "https:" ? "wss:" : "ws:";
  // The Rust gateway upgrades only `/ws` (#1235); the legacy root-path
  // upgrade died with the Node server.
  return scheme + "//" + loc.host + "/ws" + (query ? "?" + query : "");
}

export function createWebSocketConnection(
  cwd: string,
  options: WebSocketConnectionOptions = {},
): ConnectionHandle {
  const closeListeners = new Set<(info: TransportCloseInfo) => void>();
  const stateListeners = new Set<
    (state: TransportState, detail?: TransportCloseInfo) => void
  >();
  const url = options.url ?? (() => websocketUrlFor(cwd, options.location));
  const transport = new WebSocketTransport({
    ...options,
    url,
    onClose: (info) => {
      options.onClose?.(info);
      for (const listener of [...closeListeners]) listener(info);
    },
  });
  transport.onStateChange((state, detail) => {
    for (const listener of [...stateListeners]) listener(state, detail);
  });
  return {
    transport,
    isOpen: () => transport.state === "open",
    retry: () => transport.retry(),
    onClose: (listener) => {
      closeListeners.add(listener);
      return () => closeListeners.delete(listener);
    },
    onStateChange: (listener) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
  };
}

/**
 * `ConnectionHandle` over any stateful transport (the desktop gateway
 * protocol transport). Close listeners fire on terminal states with a
 * synthesized 1006 info, mirroring the WebSocket handle's contract.
 */
export function createStatefulConnectionHandle(
  transport: StatefulTransport,
  options: { onClose?: (info: TransportCloseInfo) => void } = {},
): ConnectionHandle {
  const closeListeners = new Set<(info: TransportCloseInfo) => void>();
  const stateListeners = new Set<
    (state: TransportState, detail?: TransportCloseInfo) => void
  >();
  let lastState: TransportState = transport.state ?? "idle";
  const fireClose = (info: TransportCloseInfo) => {
    options.onClose?.(info);
    for (const listener of [...closeListeners]) listener(info);
  };
  transport.onStateChange?.((state, detail) => {
    lastState = state;
    for (const listener of [...stateListeners]) listener(state, detail);
    if (detail) {
      fireClose(detail);
    } else if (state === "closed" || state === "exhausted") {
      const reason =
        state === "exhausted" ? "Reconnect exhausted" : "Transport closed";
      fireClose({
        code: 1006,
        reason,
        terminal: false,
        label: labelFor(1006, reason),
        hint: hintFor(1006, reason),
      });
    }
  });
  return {
    transport,
    isOpen: () => lastState === "open",
    retry: () => {
      if (transport.retry) transport.retry();
      else transport.connect();
    },
    onClose: (listener) => {
      closeListeners.add(listener);
      return () => closeListeners.delete(listener);
    },
    onStateChange: (listener) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
  };
}

/** In-memory/test connection factory; injectable `createSocket` exercises Transport. */
export function createConnectionFactory(
  options: WebSocketConnectionOptions & {
    createSocket: NonNullable<WebSocketTransportOptions["createSocket"]>;
  },
): (cwd: string) => ConnectionHandle {
  return (cwd) => createWebSocketConnection(cwd, options);
}

export type { WebSocketLike };
