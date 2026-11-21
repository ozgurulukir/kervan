/**
 * Shared RPC-result error guard for the web gateway.
 *
 * Loaded as a classic script before app.js in the browser and imported by the
 * node regression tests. Kept dependency-free and DOM-free so the exact same
 * decision runs in both places: a rejected RPC (data.error) must be surfaced
 * to the operator and must never fall through to a method-specific "success"
 * handler that silently reloads a list.
 */
(function (root) {
  "use strict";

  function rpcResultError(msg) {
    if (!msg || typeof msg !== "object") return null;
    if (msg.type !== "rpcResult") return null;
    const data = msg.data;
    if (!data || typeof data !== "object") return null;
    const err = data.error;
    // Match the codebase's `if (data.error)` truthiness: falsy values are
    // not errors, so they must not be surfaced as bogus failures.
    if (!err) return null;
    return typeof err === "string" ? err : String(err);
  }

  root.KervanRpcErrorGuard = Object.freeze({ rpcResultError });
})(typeof globalThis !== "undefined" ? globalThis : this);
