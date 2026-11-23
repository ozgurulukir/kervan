/**
 * Bounded exponential-backoff reconnect for the Feishu gateway's daemon link.
 *
 * Kept separate from the entry point so the schedule and the retry loop can be
 * tested with injected sleep/connect seams — no real socket or daemon needed.
 */
import { retryDelayMs } from "kervan-ipc/gateway";
import {
  isWorkspaceUntrustedError,
  workspaceUntrustedMessage,
} from "kervan-ipc/trust";

/** Attempts before the gateway gives up and tears down (see handleDaemonDisconnect). */
export const MAX_RECONNECT_ATTEMPTS = 8;

export interface BackoffOptions {
  baseMs?: number;
  maxMs?: number;
  /** Uniform jitter source in [0, 1); injectable for deterministic tests. */
  random?: () => number;
}

export interface ReconnectOptions extends BackoffOptions {
  log: {
    warn(message: string): void;
    error(message: string): void;
    info(message: string): void;
  };
  /** One reconnect attempt — resolves on success, rejects on failure. */
  connect: () => Promise<void>;
  sleep: (ms: number) => Promise<void>;
  /** Teardown + exit, called only once the attempt budget is exhausted. */
  cleanup: () => void;
  maxAttempts?: number;
}

/**
 * Delay before reconnect attempt `attempt` (1-based). Reuses the shared
 * `retryDelayMs` exponential schedule and adds equal jitter in [base/2, base]
 * so the deterministic cap stays the upper bound while concurrent gateways
 * do not retry in lockstep.
 */
export function reconnectDelayMs(
  attempt: number,
  options: BackoffOptions = {},
): number {
  const { baseMs, maxMs, random = Math.random } = options;
  const base = retryDelayMs(attempt, baseMs, maxMs);
  return Math.round(base * (0.5 + 0.5 * random()));
}

/**
 * Operator-facing last resort: the reconnect budget is spent, so tear down
 * lark-cli children and the PID file and exit for a human/wrapper to restart.
 */
export function handleDaemonDisconnect(
  log: { error(message: string): void },
  cleanup: () => void,
  attempts = 1,
): void {
  log.error(
    `Daemon connection lost — reconnect failed after ${attempts} attempt(s). Feishu surface is down; restart it (no supervisor is configured; see deploy/systemd/README.md).`,
  );
  cleanup();
}

/**
 * Retry `connect` with bounded exponential backoff. Returns true on success;
 * on exhaustion logs the operator-facing failure, calls `cleanup`, and returns
 * false. Each disconnect starts a fresh call, hence a fresh budget.
 */
export async function reconnectToDaemon(
  options: ReconnectOptions,
): Promise<boolean> {
  const {
    log,
    connect,
    sleep,
    cleanup,
    random,
    baseMs,
    maxMs,
    maxAttempts = MAX_RECONNECT_ATTEMPTS,
  } = options;

  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    const delay = reconnectDelayMs(attempt, { random, baseMs, maxMs });
    log.warn(
      `Daemon connection lost — reconnect attempt ${attempt}/${maxAttempts} in ${delay}ms...`,
    );
    await sleep(delay);
    try {
      await connect();
      log.info(`Reconnected to daemon on attempt ${attempt}/${maxAttempts}`);
      return true;
    } catch (err) {
      const trustDeny = isWorkspaceUntrustedError(err);
      if (trustDeny) {
        // The daemon refuses every retry for an untrusted workspace, so
        // burning the budget would only bury the remediation under retry
        // noise. Fail closed immediately, exactly like the startup path.
        log.error(workspaceUntrustedMessage(trustDeny));
        cleanup();
        return false;
      }
      log.error(
        `Reconnect attempt ${attempt}/${maxAttempts} failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  handleDaemonDisconnect(log, cleanup, maxAttempts);
  return false;
}
