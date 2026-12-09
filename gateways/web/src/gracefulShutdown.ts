/**
 * Graceful shutdown for the web gateway (#787).
 *
 * systemd sends SIGTERM on a deliberate stop. Without a handler the process
 * dies with the sockets still open, so the browser sees a bare 1006 and the
 * unit is recorded as `Failed with result 'exit-code'`. A restart is a
 * TRANSIENT condition: the browser must reconnect and re-derive its turn state
 * from `init`, not treat the drop as a refusal.
 *
 * The shutdown touches only the transport:
 *
 * - stop accepting new connections (HTTP listener + WS upgrades),
 * - close every live socket with 1012 ("service restart"), which every entry
 *   in `public/closeCodes.js` classifies as transient,
 * - close the HTTP server, then exit 0 once the sockets have drained.
 *
 * It deliberately does NOT tear down the per-connection IPC clients. A turn
 * may still be in flight; disconnecting its writer here would race the daemon
 * and could leave the session's submitter lock held. The sockets' own close
 * handlers own that teardown (with the detached-observer cap), and a reconnect
 * re-derives busy/outcome from `init` plus the daemon's own `session.info`
 * probe (#651/#741). A hard timer bounds the whole thing so one stuck socket
 * cannot hold the unit past systemd's timeout.
 *
 * Every side effect is injected so a test can drive both signals and the
 * forced-exit path without sending a real signal to the test runner.
 */
/** 1012 = "service restart": a transient close in the client's table. */
export const WS_RESTART_CLOSE_CODE = 1012;
/** Why the socket closed. 1012 is transient on the code alone. */
export const WS_RESTART_REASON = "Server restarting";

export type ShutdownSignal = "SIGTERM" | "SIGINT";

/** The socket surface the shutdown needs. */
export interface RestartableSocket {
  readyState: number;
  close(code?: number, reason?: string): void;
  terminate(): void;
}

/** The WebSocketServer surface the shutdown needs. */
export interface RestartableWss {
  clients: ReadonlySet<RestartableSocket>;
  close(callback?: (error?: Error) => void): void;
}

/** The HTTP server surface the shutdown needs. */
export interface RestartableHttpServer {
  close(callback?: (error?: Error) => void): void;
}

export interface ShutdownDeps {
  wss: RestartableWss;
  httpServer: RestartableHttpServer;
  log: { info(message: string): void; warn(message: string): void };
  /** Injected instead of calling process.exit directly. */
  exit: (code: number) => void;
  /** Hard cap before a forced exit; defaults to 5 seconds. */
  forceExitMs?: number;
  /** Install signal handlers; omitted in production (main() wires process.on). */
  register?: (signal: ShutdownSignal, handler: () => void) => void;
  /** Timer seams, so the forced-exit path is exercised without waiting. */
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
  /**
   * Runs at shutdown entry, before any socket is touched — e.g. stopping a
   * periodic heartbeat sweep whose `terminate()` (close 1006) would race
   * the deliberate 1012 drain below.
   */
  beforeDrain?: () => void;
}

export interface Shutdown {
  /** The idempotent function installed for both signals. */
  onSignal(signal: string): void;
}

/**
 * Build the shutdown handler. `register`, when supplied, installs both signal
 * handlers; the returned `onSignal` is always available for a direct call.
 */
export function createShutdownHandler(deps: ShutdownDeps): Shutdown {
  const forceExitMs = deps.forceExitMs ?? 5_000;
  const setTimer = deps.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  const clearTimer =
    deps.clearTimer ?? ((handle) => clearTimeout(handle as NodeJS.Timeout));

  const onSignal = (signal: string): void => {
    if (onSignal.shuttingDown) return;
    onSignal.shuttingDown = true;
    deps.log.info(`[web] graceful shutdown (${signal})`);
    try {
      deps.beforeDrain?.();
    } catch (err) {
      // A failing hook must not wedge the drain: the throw would skip the hard
      // timer and both closes, and `shuttingDown` would make a second signal a
      // no-op, so the process would hang until systemd kills it.
      deps.log.warn(
        `[web] shutdown hook failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }

    let exited = false;
    let forceHandle: unknown;
    const finish = (forced: boolean): void => {
      if (exited) return;
      exited = true;
      if (forceHandle !== undefined) clearTimer(forceHandle);
      if (forced) {
        deps.log.warn(
          `[web] shutdown timed out after ${forceExitMs}ms; forcing exit`,
        );
      }
      deps.exit(0);
    };
    forceHandle = setTimer(() => finish(true), forceExitMs);

    // Stop accepting at both layers before touching live sockets.
    deps.httpServer.close(() => {});
    // wss.close() stops upgrades and fires its callback once every client has
    // closed. We close the clients ourselves so the browser gets a classifiable
    // code instead of a bare 1006; a client that never closes leaves the
    // callback pending and the hard timer ends the unit anyway.
    deps.wss.close(() => finish(false));
    for (const ws of deps.wss.clients) {
      try {
        if (ws.readyState === 1 /* OPEN */) {
          ws.close(WS_RESTART_CLOSE_CODE, WS_RESTART_REASON);
        } else if (ws.readyState === 0 /* CONNECTING */) {
          ws.terminate();
        }
      } catch {
        // A socket that died mid-close is already gone; nothing left to drain.
      }
    }
  };
  onSignal.shuttingDown = false;

  deps.register?.("SIGTERM", () => onSignal("SIGTERM"));
  deps.register?.("SIGINT", () => onSignal("SIGINT"));
  return { onSignal };
}
