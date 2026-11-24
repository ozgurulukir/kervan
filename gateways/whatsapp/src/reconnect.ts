/**
 * Bounded, jittered exponential-backoff reconnect for the WhatsApp gateway's daemon link.
 */
import { retryDelayMs } from "kervan-ipc/gateway";

export const MAX_RECONNECT_ATTEMPTS = 8;

export interface BackoffOptions {
  baseMs?: number;
  maxMs?: number;
  random?: () => number;
}

export interface ReconnectOptions extends BackoffOptions {
  log: {
    warn(message: string): void;
    error(message: string): void;
    info(message: string): void;
  };
  connect: () => Promise<void>;
  sleep: (ms: number) => Promise<void>;
  onExhausted: () => void;
  maxAttempts?: number;
}

export function reconnectDelayMs(
  attempt: number,
  options: BackoffOptions = {},
): number {
  const { baseMs = 5_000, maxMs = 300_000, random = Math.random } = options;
  const base = retryDelayMs(attempt, baseMs, maxMs);
  return Math.round(base * (0.5 + 0.5 * random()));
}

export async function runReconnectLoop(
  opts: ReconnectOptions,
): Promise<boolean> {
  const maxAttempts = opts.maxAttempts ?? MAX_RECONNECT_ATTEMPTS;
  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    const delay = reconnectDelayMs(attempt, opts);
    opts.log.warn(
      `Reconnect attempt ${attempt}/${maxAttempts} in ${delay}ms...`,
    );
    await opts.sleep(delay);
    try {
      await opts.connect();
      return true;
    } catch (err) {
      opts.log.error(`Reconnect attempt ${attempt} failed: ${err}`);
    }
  }
  opts.log.error(
    `Exhausted ${maxAttempts} daemon reconnect attempts — shutting down`,
  );
  opts.onExhausted();
  return false;
}
