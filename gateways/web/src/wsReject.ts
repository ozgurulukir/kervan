// Refusing a WebSocket *after* the handshake, in a way the client can act on.
//
// A gateway refusal that happens inside `wss.on("connection")` looks, to the
// browser, like a successful connection that then dies: `onopen` fires, the
// error frame arrives, the socket closes. `onopen` is where the client zeroes
// its reconnect budget, so a bare `close()` here made a permanent refusal
// indistinguishable from a transient drop — and a tab with a workspace the
// gateway will never accept retried at base delay forever (#779: 18,755
// rejections in 16.7 h for one deleted directory).
//
// The close code is the only channel that survives that ordering, so refusals
// carry one, and `public/reconnect.js` classifies on it. Both sides must agree;
// `wsReject.test.ts` asserts the two lists are equal.

/** Only the shared `home` session may be requested explicitly. */
export const CLOSE_SESSION_NOT_ALLOWED = 4401;

/** The requested workspace is not (or no longer) inside the allowed roots. */
export const CLOSE_WORKSPACE_NOT_ALLOWED = 4403;

export interface RefusableSocket {
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

/**
 * Send the human-readable error frame, then close with a classifiable code.
 *
 * The frame comes first and its failure is swallowed: a socket that died
 * between the handshake and this call must not take the gateway down, and the
 * close code is what actually drives the client.
 */
export function rejectSocket(
  ws: RefusableSocket,
  refusal: { code: number; reason: string; message: string },
): void {
  try {
    ws.send(JSON.stringify({ type: "error", message: refusal.message }));
  } catch {
    // Already closed: the close below is still the signal that matters.
  }
  try {
    ws.close(refusal.code, refusal.reason);
  } catch {
    // `close()` throws only on an invalid code/reason; ours are constants.
  }
}

/**
 * The message texts live here, next to the code that carries them, so a client
 * that keys off `type: "error"` and an operator reading the journal still see
 * one sentence per refusal reason.
 */
const SESSION_REFUSAL = {
  code: CLOSE_SESSION_NOT_ALLOWED,
  reason: "session-not-allowed",
  message:
    "Client-supplied session ids are not accepted; only the shared 'home' session may be requested.",
} as const;

const WORKSPACE_REFUSAL = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: "workspace-not-allowed",
  message: "Workspace path is not in the gateway's allowed roots.",
} as const;

/** Refuse a client-supplied session id (#779: classified, throttled, halted). */
export function rejectSessionId(
  ws: RefusableSocket,
  requestedSession: string,
  log: RejectionLog,
): void {
  log.log(
    `session:${requestedSession.slice(0, 120)}`,
    "[web-auth] rejected client-supplied session id",
  );
  rejectSocket(ws, SESSION_REFUSAL);
}

/**
 * Refuse a workspace outside the allowed roots. `requested` is the raw
 * client-supplied path: the canonical form is what was rejected, but two
 * spellings of one dead directory are one storm, and the raw path is the one
 * the operator can match against their own tab.
 */
export function rejectWorkspace(
  ws: RefusableSocket,
  requested: string,
  log: RejectionLog,
): void {
  log.log(
    `cwd:${requested.slice(0, 120)}`,
    "[web-auth] rejected workspace outside the allowed roots",
  );
  rejectSocket(ws, WORKSPACE_REFUSAL);
}

export interface RejectionLog {
  /** Record one refusal of `key` (a cwd or session id) and log it at most once per window. */
  log(key: string, message: string): void;
}

/**
 * Collapse a retry storm into one log line per key per window.
 *
 * A client on a stale workspace can retry every second; logging each attempt
 * both floods the journal (#779: ~2,400 lines/hour) and buries the one line an
 * operator needs. Repeats are counted and reported as a rollup on the next
 * line for that key, so the volume is never lost — only the duplication.
 *
 * The key map is capped: keys are client-supplied, so an unbounded map is a
 * memory-exhaustion oracle for anyone who can open a socket.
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

  return {
    log(key: string, message: string) {
      const at = now();
      const entry = seen.get(key);
      if (entry && at - entry.at < windowMs) {
        entry.suppressed += 1;
        return;
      }
      if (!entry && seen.size >= maxKeys) {
        // Saturated: report the flood rather than per-key detail. Still
        // windowed, so a spray cannot log unboundedly either.
        const overflow = seen.get("");
        if (overflow && at - overflow.at < windowMs) {
          overflow.suppressed += 1;
          return;
        }
        seen.set("", { at, suppressed: 0 });
        const prior = overflow?.suppressed ?? 0;
        opts.warn(
          `[web-auth] refused ${maxKeys}+ distinct workspaces` +
            (prior ? ` (suppressed ${prior} since last log)` : ""),
        );
        return;
      }
      const suppressed = entry?.suppressed ?? 0;
      seen.set(key, { at, suppressed: 0 });
      opts.warn(message + (suppressed ? ` (suppressed ${suppressed})` : ""));
    },
  };
}
