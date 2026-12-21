/**
 * The only wire seam the side panels talk through (#1239).
 *
 * Successors of the legacy `panelRpc` / `mbSend` helpers: frames go
 * out as `{action:"rpc", method, params?}` (params omitted entirely
 * for unit-variant methods, exactly as `app.js` did) and mailbox
 * requests as `{action:"mailbox", method, params?}`. A transport
 * that is not open yet drops the frame and reports `false` instead
 * of throwing, mirroring the legacy behaviour where a panel painted
 * "Loading…" and the reconnect path re-issued the request.
 *
 * Replies are consumed by subscribing on the same `Transport`:
 * `rpcResult` frames carry `{method, data}`, `mailboxResult` frames
 * carry `{method, data?, error?}` (see `protocol/generated.ts`).
 */
import type { Transport, WireFrame } from "../transport/types";

/** Fire-and-forget RPC sender; `false` when the transport is not open. */
export type PanelRpc = (method: string, params?: unknown) => boolean;

export function sendRpc(
  transport: Transport,
  method: string,
  params?: unknown,
): boolean {
  const frame: Record<string, unknown> = { action: "rpc", method };
  if (params !== undefined) frame.params = params;
  return trySend(transport, frame);
}

export function sendMailbox(
  transport: Transport,
  method: string,
  params?: unknown,
): boolean {
  const frame: Record<string, unknown> = { action: "mailbox", method };
  if (params !== undefined) frame.params = params;
  return trySend(transport, frame);
}

/** Bind a `PanelRpc` to one transport (the call shape panels inject). */
export function panelRpcFor(transport: Transport): PanelRpc {
  return (method, params) => sendRpc(transport, method, params);
}

function trySend(
  transport: Transport,
  frame: Record<string, unknown>,
): boolean {
  try {
    transport.send(JSON.stringify(frame));
    return true;
  } catch {
    return false;
  }
}

/**
 * Subscribe to `rpcResult` frames for one method. The callback gets
 * the frame's `data` (still `unknown` — narrow with `model.ts`) and
 * the whole frame. Returns the unsubscribe.
 */
export function onRpcResult(
  transport: Transport,
  method: string,
  onData: (data: unknown, frame: WireFrame) => void,
): () => void {
  return transport.onFrame((frame) => {
    if (frame.type === "rpcResult" && frame.method === method) {
      onData(frame.data, frame);
    }
  });
}

/** Subscribe to every `mailboxResult` frame (list/detail/thread/health). */
export function onMailboxResult(
  transport: Transport,
  onFrame: (frame: WireFrame) => void,
): () => void {
  return transport.onFrame((frame) => {
    if (frame.type === "mailboxResult") onFrame(frame);
  });
}

/** Subscribe to frames of one `type` (e.g. `teamEvent`, `catalogEvent`). */
export function onFrameType(
  transport: Transport,
  type: string,
  onFrame: (frame: WireFrame) => void,
): () => void {
  return transport.onFrame((frame) => {
    if (frame.type === type) onFrame(frame);
  });
}
