// Throttled, sanitized journal lines for repeated gateway refusals.
//
// Split out of `wsReject.ts` because the two responsibilities are separable and
// each is easier to test alone: this file never touches a socket.

export interface RejectionLog {
  /** Record one refusal of `key` and log it at most once per window. */
  log(key: string, message: string): void;
}

/**
 * Client-supplied text rendered into a log line.
 *
 * `?cwd=` is fully client-controlled, so a raw interpolation lets a request
 * forge journal lines and feed escape sequences to a terminal
 * (`?cwd=%0a2026-01-01 …`). Printable ASCII only, bounded — the shape
 * `wsDispatch.ts` uses for its method names.
 */
export function loggable(value: string, limit = 80): string {
  return String(value ?? "")
    .replace(/[^\x20-\x7e]/g, "")
    .slice(0, limit);
}

/**
 * Collapse a retry storm into one log line per key per window.
 *
 * A client on a stale workspace can retry every second; logging each attempt
 * floods the journal (#779: ~2,400 lines/hour) and buries the one line an
 * operator needs. Repeats are counted and reported as a rollup on the next
 * line for that key, so the volume is never lost — only the duplication. The
 * line names its key: "a workspace was refused" without the path is
 * unactionable, which was the first version of this helper's bug.
 *
 * The key map is capped: keys are client-supplied, so an unbounded map is a
 * memory-exhaustion oracle for anyone who can open a socket. Expired entries
 * are swept before the cap is consulted, so a long-lived gateway does not
 * permanently lose per-key detail after 64 distinct paths over its lifetime.
 *
 * Rate, stated rather than implied: in the long run at most `maxKeys + 1` lines
 * per minute for one log instance, because each key has its own window — and a
 * key that logs at both edges of a minute can land twice inside it.
 */
export function createRejectionLog(opts: {
  warn: (message: string) => void;
  now?: () => number;
  windowMs?: number;
  maxKeys?: number;
}): RejectionLog {
  const now = opts.now ?? (() => Date.now());
  const windowMs = opts.windowMs ?? 60_000;
  const maxKeys = opts.maxKeys ?? 64;
  const seen = new Map<string, { at: number; suppressed: number }>();
  // Outside the map: the rollup is not a key, and giving it a slot made the
  // real capacity `maxKeys - 1` and the count a lie.
  let overflow: { at: number; suppressed: number } | null = null;

  /**
   * Whether this key's window is still open. A clock that moved BACKWARDS
   * (`at < since`, an NTP step) is treated as expired rather than as zero
   * elapsed: a duplicate line is harmless, while a silenced key hides the
   * storm this log exists to name.
   */
  const stillFresh = (at: number, since: number) =>
    at >= since && at - since < windowMs;
  const sweepExpired = (at: number) => {
    for (const [key, entry] of seen) {
      if (!stillFresh(at, entry.at)) seen.delete(key);
    }
  };

  return {
    log(key: string, message: string) {
      const at = now();
      const entry = seen.get(key);
      if (entry && stillFresh(at, entry.at)) {
        entry.suppressed += 1;
        return;
      }
      // An expired key is also the moment to retire a stale overflow rollup:
      // otherwise its accumulated count is never emitted after the map frees
      // up, contradicting "the volume is never lost" (#1224 review).
      if (overflow && !stillFresh(at, overflow.at)) {
        const suppressed = overflow.suppressed;
        overflow = null;
        if (suppressed) {
          opts.warn(
            `[web-auth] distinct-value rollup (suppressed ${suppressed})`,
          );
        }
      }
      if (!entry) {
        sweepExpired(at);
        if (seen.size >= maxKeys) {
          if (overflow && stillFresh(at, overflow.at)) {
            overflow.suppressed += 1;
            return;
          }
          const suppressed = overflow?.suppressed ?? 0;
          overflow = { at, suppressed: 0 };
          opts.warn(
            `[web-auth] refusing more than ${maxKeys} distinct values; ` +
              `per-value detail is rolled up into this line ` +
              `(long-run ${maxKeys + 1}/min)` +
              (suppressed ? ` (suppressed ${suppressed})` : ""),
          );
          return;
        }
      }
      const suppressed = entry?.suppressed ?? 0;
      seen.set(key, { at, suppressed: 0 });
      opts.warn(
        `${message} (${loggable(key)})` +
          (suppressed ? ` (suppressed ${suppressed})` : ""),
      );
    },
  };
}
