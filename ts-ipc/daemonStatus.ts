/**
 * Doctor's "Daemon Socket" verdict.
 *
 * `kervan doctor` used to render two independent liveness sources side by side:
 *
 *   1. the fixed rendezvous socket file merely *existing* on disk
 *      (`resolveFixedSocket` + `fs.existsSync`), and
 *   2. the live count from `discoverDaemons()`.
 *
 * Nothing cross-checked them, so the line could contradict itself in both
 * directions:
 *
 *   - a stale socket file left behind by a killed daemon made the file-exists
 *     disjunct true while the registry scan found zero live daemons, printing
 *     `✓ Active (found 0 running daemon(s))` — green, yet self-refuting;
 *   - conversely a live daemon whose rendezvous lives outside the scanned
 *     directory produced the same contradictory text.
 *
 * This module is the single reconciliation point: the live count wins, socket
 * existence alone can only ever yield `degraded` (never green `active`), and
 * `active` is *never* printed together with a zero count.
 *
 * Pure by design — no fs, no sockets, no env. The caller does the probing.
 */

export type DaemonSocketLevel = "active" | "degraded" | "idle";

export interface DaemonSocketStatus {
  level: DaemonSocketLevel;
  /** Leading glyph for the doctor line. */
  mark: string;
  /** Human-readable verdict, without colour codes or the leading indent. */
  text: string;
}

/**
 * Reconcile the fixed socket file's presence with the number of live daemons
 * that answered discovery.
 *
 * - `liveDaemons > 0` → `active` (green), count-bearing text.
 * - socket present, zero live → `degraded`: stale socket file, auto-start hint.
 * - neither → `idle`, auto-start hint.
 */
export function daemonSocketStatus(
  socketFilePresent: boolean,
  liveDaemons: number,
): DaemonSocketStatus {
  const live = Number.isFinite(liveDaemons)
    ? Math.max(0, Math.trunc(liveDaemons))
    : 0;

  if (live > 0) {
    return {
      level: "active",
      mark: "✓",
      text: `Active (found ${live} running daemon(s))`,
    };
  }

  if (socketFilePresent) {
    return {
      level: "degraded",
      mark: "⚠",
      text: "Degraded — stale socket, no live daemon (auto-starts on next use)",
    };
  }

  return {
    level: "idle",
    mark: "○",
    text: "Idle (will auto-start when needed)",
  };
}
