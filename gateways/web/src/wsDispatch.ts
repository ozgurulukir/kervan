/**
 * Testable WebSocket RPC-gate helper extracted from server.ts (#675).
 */
import type { WebSocket } from "ws";
import { isRpcMethodAllowed } from "./rpcAllowlist.js";
import { sanitizeRpcParams } from "./rpcParams.js";

export interface RpcIpcTarget {
  request<T = unknown>(
    method: string,
    params?: unknown,
    timeoutMs?: number,
  ): Promise<T>;
}

export async function handleRpcAction(opts: {
  method: unknown;
  params: unknown;
  ipc: RpcIpcTarget;
  ws: Pick<WebSocket, "send">;
  warn: (msg: string) => void;
}): Promise<void> {
  const { method: rpcMethod, params, ipc, ws, warn } = opts;
  if (typeof rpcMethod !== "string" || !isRpcMethodAllowed(rpcMethod)) {
    const rejected = String(rpcMethod)
      .replace(/[^\x20-\x7e]/g, "")
      .slice(0, 80);
    warn(`[web-auth] rejected rpc method: ${rejected}`);
    ws.send(
      JSON.stringify({
        type: "rpcResult",
        method: rejected,
        data: { error: "Unsupported rpc method" },
      }),
    );
    return;
  }

  const sanitized = sanitizeRpcParams(rpcMethod, params);
  if (!sanitized.ok) {
    warn(`[web-auth] rejected rpc params: ${sanitized.error}`);
    ws.send(
      JSON.stringify({
        type: "rpcResult",
        method: rpcMethod,
        data: { error: sanitized.error },
      }),
    );
    return;
  }

  const result = await ipc.request(rpcMethod, sanitized.params, 0);
  ws.send(
    JSON.stringify({
      type: "rpcResult",
      method: rpcMethod,
      data: result,
    }),
  );
}
