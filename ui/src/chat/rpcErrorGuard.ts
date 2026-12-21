/**
 * RPC-result error guard (#1200).
 *
 * A rejected RPC (`data.error`) must surface to the operator and never fall
 * through to a method-specific success handler. Pure and DOM-free.
 */
export function rpcResultError(msg: unknown): string | null {
  if (!msg || typeof msg !== "object") return null;
  const record = msg as { type?: unknown; data?: unknown };
  if (record.type !== "rpcResult") return null;
  const data = record.data;
  if (!data || typeof data !== "object") return null;
  const err = (data as { error?: unknown }).error;
  if (!err) return null;
  return typeof err === "string" ? err : String(err);
}
