/**
 * Daemon discovery for the web gateway.
 *
 * IpcClient, DaemonInfo and resolveFixedSocket come from the shared
 * kervan-ipc package (single source of truth for JSON-RPC/local-socket
 * transport). Extracted from server.ts as an importable seam — server.ts
 * runs `main()` at import time and cannot be unit-tested directly.
 */
import * as fs from "fs";
import {
  discoverDaemons as discoverDaemonsFromIpc,
  processAlive,
  resolveFixedSocket,
  validateDaemonMeta,
  type DaemonInfo,
} from "kervan-ipc";

/**
 * Discover running Kervan daemons: prefer the fixed socket (P3-1c) with its
 * sibling meta file, then fall back to the shared legacy-directory scan.
 * Unlike ts-ipc's DaemonConnector, this reads the fixed socket's meta file —
 * schema-guarded via `validateDaemonMeta` — so the gateway can display the
 * daemon's real pid/cwd.
 *
 * win32: `fixed_socket_path` is None (Rust paths.rs) and pipes cannot be
 * stat'ed, so this degrades to the shared meta-directory scan
 * (`%TEMP%/kervan-sockets/*.json`, liveness via `processAlive` only — the
 * #915 EPERM-tolerant probe); `meta.socket` is handed straight to
 * `IpcClient.connect`, which maps it onto the named pipe — no existsSync
 * probe anywhere on that path. POSIX fixed-socket branch: the meta's pid
 * answers the same `processAlive` probe, and a dead pid falls to the
 * synthesized entry (#917 — a crash leaves the socket file behind, so the
 * file alone proves nothing).
 */
export function discoverDaemons(legacyDir?: string): DaemonInfo[] {
  const fixed = resolveFixedSocket();
  if (fixed && fs.existsSync(fixed)) {
    const metaPath = fixed.replace(/\.sock$/, ".json");
    try {
      // Schema-guard the parse before casting (the shared scan path
      // validates for the same reason, ts-ipc/daemon.ts): a malformed meta
      // would otherwise reach the UI as a DaemonInfo with wrong-typed or
      // missing fields. Null is as stale as a missing file.
      const meta: DaemonInfo | null = validateDaemonMeta(
        JSON.parse(fs.readFileSync(metaPath, "utf-8")),
      );
      // The probe's answer is load-bearing (#917): a crashed daemon leaves
      // the socket file behind (no unwind, no drop), so the file alone
      // proves nothing — a dead pid's real meta must not be served as
      // alive. EPERM leans alive (the #915 contract, one home in
      // `processAlive`); every other failure drops to the synthesized
      // entry, same as a missing/stale meta.
      if (!meta || !processAlive(meta.pid)) {
        throw new Error("dead pid or malformed meta");
      }
      // Deliberately no metaFileTrustworthy/socketEndpointTrustworthy here,
      // unlike the shared legacy scan (ts-ipc/daemon.ts): that scan's
      // directory contract cannot be assumed everywhere (the Windows
      // rendezvous dirs are Users-readable and %TEMP%\kervan-sockets is
      // Users-writable), while fixed_socket_path lives in the user's 0700
      // runtime dir, so only the daemon writes these files (#928 review).
      if (!fs.existsSync(meta.socket)) throw new Error("stale meta");
      return [meta];
    } catch {
      // No/stale meta file, or the recorded pid is gone — the socket
      // itself is the source of truth. pid -1 marks the entry as
      // synthesized (display only).
      return [
        { pid: -1, cwd: "", session_id: "", socket: fixed, started_at: "" },
      ];
    }
  }
  return discoverDaemonsFromIpc(legacyDir);
}
