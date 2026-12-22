/**
 * Desktop chat connection factory (#1240): one bridge connection per
 * tab (plus a control connection for abort/permission), speaking the
 * gateway dialect through `GatewayProtocolTransport`. This is the
 * transport-aware replacement for the hard-coded WebSocket factory —
 * in the Tauri webview there is no `window.location.host` daemon to
 * dial, so tabs must ride the direct IPC bridge instead.
 */
import { isTauriRuntime } from "../transport/createTransport";
import { GatewayProtocolTransport } from "../transport/gatewayProtocol";
import type { StatefulTransport } from "../transport/rawRequester";
import { TauriTransport } from "../transport/tauriTransport";
import {
  createStatefulConnectionHandle,
  createWebSocketConnection,
  type WebSocketConnectionOptions,
} from "./connection";
import type { ConnectionHandle } from "./types";

export interface TauriConnectionOptions {
  /** Raw bridge factory (test seam); receives the connection id. */
  createRawTransport?: (connectionId: string) => StatefulTransport;
}

export function createTauriConnection(
  cwd: string,
  options: TauriConnectionOptions = {},
): ConnectionHandle {
  const key = `chat:${cwd}`;
  const home = cwd === "__home__" || cwd === "__default__";
  const createRaw =
    options.createRawTransport ??
    ((connectionId: string) => new TauriTransport({ connectionId }));
  const transport = new GatewayProtocolTransport(createRaw(key), {
    initialize: {
      cwd: home ? "" : cwd,
      sharedSessionId: home ? "home" : "web",
    },
    frameCwd: cwd,
    control: createRaw(`${key}:control`),
    createGrantTransport: () => createRaw(`${key}:trust`),
  });
  return createStatefulConnectionHandle(transport);
}

/**
 * The one chat connection factory: Tauri webview → direct daemon IPC,
 * browser → WebSocket to `kervan-web`. Callers never branch on runtime.
 */
export function createRuntimeConnection(
  cwd: string,
  options: {
    isTauri?: boolean;
    tauri?: TauriConnectionOptions;
    webSocket?: WebSocketConnectionOptions;
  } = {},
): ConnectionHandle {
  const tauri = options.isTauri ?? isTauriRuntime();
  return tauri
    ? createTauriConnection(cwd, options.tauri)
    : createWebSocketConnection(cwd, options.webSocket);
}
