/**
 * Doctor's "Daemon Socket" verdict.
 *
 * `kervan doctor` used to render two independent liveness sources side by
 * side:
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
 *   - conversely a live daemon whose meta file lived outside the scanned
 *     directory produced the same contradictory text.
 *
 * This module is the single reconciliation point. Its input is an
 * observation, not a file-existence guess: `socketAnswers` comes from a real
 * connect (`probeSocketAnswer`), so "stale" can only ever be said about a
 * socket that refused/never answered, and "active" is never printed with a
 * zero count — the zero-count green line says the *registry* is empty and
 * names the likely reason (`KERVAN_SOCKET_DIR`) instead of claiming a
 * daemon count it cannot know.
 *
 * Pure by design — no fs, no sockets, no env. `probeDaemonSocket` (daemon.ts)
 * gathers the observation; this module only decides what it means.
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
 * What the caller actually observed — every field is measured, never
 * inferred from another:
 *
 * - `socketPath`: the socket the verdict is about (the answering one when
 *   there is one, else the fixed rendezvous path). Surfaced in the degraded
 *   hint so operators can act on it.
 * - `socketFilePresent`: the fixed socket *file* exists (POSIX stat only —
 *   always false on win32, where pipes cannot be stat'ed).
 * - `socketAnswers`: a cheap connect to `socketPath` succeeded. The only
 *   positive liveness signal.
 * - `liveDaemons`: meta files whose owning process is alive.
 */
export interface DaemonSocketObservation {
  socketPath: string | null;
  socketFilePresent: boolean;
  socketAnswers: boolean;
  liveDaemons: number;
}

/**
 * Reconcile the observed socket liveness with the registry count.
 *
 * - socket answers → `active`, carrying the registry count (or, when the
 *   registry is empty, an honest note about where a daemon may have
 *   registered) — never "found 0".
 * - socket does not answer but the registry has a live daemon → `active`
 *   with the count, noting the fixed socket did not answer.
 * - socket file present, nothing answers, empty registry → `degraded`:
 *   stale socket file, with its path.
 * - nothing present, nothing live → `idle`, auto-start hint.
 */
export function daemonSocketStatus(
  observed: DaemonSocketObservation,
): DaemonSocketStatus {
  const live = Number.isFinite(observed.liveDaemons)
    ? Math.max(0, Math.trunc(observed.liveDaemons))
    : 0;
  const pathNote = observed.socketPath ? ` at ${observed.socketPath}` : "";

  if (observed.socketAnswers) {
    return {
      level: "active",
      mark: "✓",
      text:
        live > 0
          ? `Active (socket answering; ${live} live daemon(s) discovered)`
          : "Active (socket answering; registry empty — rendezvous may live under KERVAN_SOCKET_DIR)",
    };
  }

  if (live > 0) {
    return {
      level: "active",
      mark: "✓",
      text: `Active (${live} live daemon(s) discovered; fixed socket${pathNote} not answering)`,
    };
  }

  if (observed.socketFilePresent) {
    return {
      level: "degraded",
      mark: "⚠",
      text: `Degraded — stale socket file${pathNote}, no daemon answering`,
    };
  }

  return {
    level: "idle",
    mark: "○",
    text: "Idle (will auto-start when needed)",
  };
}
