/** Reconnect policy shared by WebSocketTransport and future transports. */
export const MAX_RECONNECT_ATTEMPTS = 8;

export type ReconnectPlan = { attempts: number; delayMs: number };

/**
 * Delay before the next attempt, or `null` once the budget is spent. Jitter is
 * ±20% so tabs opened together do not reconnect in the same millisecond.
 */
export function planReconnect(
  attempts: number,
  rand: () => number = Math.random,
): ReconnectPlan | null {
  if (!(attempts >= 1)) return null;
  if (attempts > MAX_RECONNECT_ATTEMPTS) return null;
  const base = Math.min(15000, 1000 * Math.pow(1.5, attempts));
  const jitter = typeof rand === "function" ? rand() : Math.random();
  return {
    attempts,
    delayMs: Math.round(base * (0.8 + jitter * 0.4)),
  };
}
