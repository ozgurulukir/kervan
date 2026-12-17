/**
 * One failure counter for every web gateway token-guess surface (#1199).
 *
 * `/api/auth`, the entry document and the WebSocket upgrade all front the
 * same master token without any rate limit. A failed guess now buys a short
 * exponential delay and, after `lockoutAfter` guesses, a long lockout. The
 * clock is injected so tests prove the schedule without sleeping.
 */
export interface AuthThrottleOptions {
  baseDelayMs?: number;
  maxDelayMs?: number;
  lockoutAfter?: number;
  lockoutMs?: number;
  capacity?: number;
  nowMs?: () => number;
}

export interface ThrottleDecision {
  allowed: boolean;
  retryAfterMs: number;
}

interface FailureRecord {
  failures: number;
  blockedUntil: number;
  lastSeen: number;
}

export interface AuthThrottle {
  admit(key: string | undefined, at?: number): ThrottleDecision;
  recordFailure(key: string | undefined, at?: number): void;
  recordSuccess(key: string | undefined): void;
  readonly size: number;
}

export function createAuthThrottle(
  options: AuthThrottleOptions = {},
): AuthThrottle {
  const baseDelayMs = options.baseDelayMs ?? 250;
  const maxDelayMs = options.maxDelayMs ?? 30_000;
  const lockoutAfter = options.lockoutAfter ?? 8;
  const lockoutMs = options.lockoutMs ?? 5 * 60_000;
  const capacity = options.capacity ?? 512;
  const now = options.nowMs ?? Date.now;
  const records = new Map<string, FailureRecord>();

  function store(key: string, record: FailureRecord): void {
    records.delete(key);
    records.set(key, record);
    // A flood of distinct source addresses must not grow the map forever.
    while (records.size > capacity) {
      let oldest: string | undefined;
      let at = Infinity;
      for (const [k, v] of records) {
        if (v.lastSeen < at) {
          oldest = k;
          at = v.lastSeen;
        }
      }
      if (oldest === undefined) break;
      records.delete(oldest);
    }
  }

  return {
    admit(key, at = now()) {
      const record = records.get(key ?? "unknown");
      if (!record || at >= record.blockedUntil) {
        return { allowed: true, retryAfterMs: 0 };
      }
      return {
        allowed: false,
        retryAfterMs: record.blockedUntil - at,
      };
    },
    recordFailure(key, at = now()) {
      const k = key ?? "unknown";
      const previous = records.get(k);
      const record: FailureRecord = {
        failures: (previous?.failures ?? 0) + 1,
        blockedUntil: 0,
        lastSeen: at,
      };
      if (record.failures >= lockoutAfter) {
        record.blockedUntil = at + lockoutMs;
      } else {
        record.blockedUntil =
          at + Math.min(maxDelayMs, baseDelayMs * 2 ** (record.failures - 1));
      }
      store(k, record);
    },
    recordSuccess(key) {
      records.delete(key ?? "unknown");
    },
    get size() {
      return records.size;
    },
  };
}
