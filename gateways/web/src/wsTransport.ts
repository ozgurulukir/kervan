/**
 * Outbound WebSocket hygiene for the gateway: backpressure and liveness.
 *
 * The daemon streams tokens faster than a phone on wifi can drain them, and
 * `ws` buffers every frame the kernel will not take yet. Without a ceiling the
 * gateway's heap grows with the client's backlog — one slow tab can hold
 * hundreds of megabytes. Two rules here:
 *
 *  1. `safeSend` refuses to queue past `MAX_BUFFERED_BYTES` and closes the
 *     socket instead (1013 "try again later"). Closing is deliberate: dropping
 *     a delta frame silently would leave the transcript corrupt with no signal
 *     to anyone, while a close is visible, reconnectable and re-syncable via
 *     `init`. Backpressure must never be silent data loss.
 *  2. A half-open socket (laptop lid closed, tunnel gone) looks `OPEN` to
 *     Node forever and pins one of the gateway's 32 connection slots. The
 *     heartbeat pings each client and terminates the ones that stopped
 *     answering.
 *
 * Liveness lives in a WeakSet rather than a mutated `ws.isAlive` property: the
 * socket object is not ours, and a set that cannot outlive its keys is exactly
 * the lifetime wanted here.
 */
import type { WebSocket } from "ws";

/** 8 MiB: ~2 minutes of streaming deltas for a slow link, not a leak. */
export const MAX_BUFFERED_BYTES = 8 * 1024 * 1024;
/** 30 s per sweep; a client is terminated after MISSES_BEFORE_TERMINATE. */
export const HEARTBEAT_INTERVAL_MS = 30_000;
/**
 * Two missed pongs (~90 s end to end): a phone whose radio dozed, or a link in
 * TCP retransmit backoff, still gets a second chance; the sweep after the
 * second unanswered ping terminates.
 */
export const MISSES_BEFORE_TERMINATE = 2;
/** RFC 6455 1013 — "Try Again Later": the client should reconnect. */
export const CLOSE_BACKPRESSURE = 1013;

const OPEN = 1;

/** Consecutive unanswered pings per socket, cleared by any pong. */
const strikes = new WeakMap<WebSocket, number>();
/** Sockets already warned about, so a stalled client logs once, not per frame. */
const warned = new WeakSet<WebSocket>();

export interface SafeSendOptions {
  maxBufferedBytes?: number;
  /** Called when a frame is refused; defaults to closing the socket. */
  onOverflow?: (ws: WebSocket, buffered: number) => void;
  /** Short tag for the warning line ("stream", "team-event", …). */
  label?: string;
  warn?: (message: string) => void;
}

/**
 * May this frame be queued for this socket? Refuses (and closes) once the
 * client's backlog is over budget. The decision is split out so the single
 * choke point installed by `guardOutbound` and the direct `safeSend` call
 * share exactly one rule.
 */
function admit(ws: WebSocket, opts: SafeSendOptions = {}): boolean {
  // A closing socket is not a backpressure event: the close is already in
  // flight and escalating would only mask the real reason it went away. Frames
  // sent after close are dropped SILENTLY on purpose — `ws` used to raise
  // ERR_SOCKET_CLOSED here, but the close handler already logs the cause and a
  // per-frame error for a socket the caller can see is closed is noise.
  if (ws.readyState !== OPEN) return false;

  const limit = opts.maxBufferedBytes ?? MAX_BUFFERED_BYTES;
  const buffered = ws.bufferedAmount ?? 0;
  if (buffered <= limit) return true;

  if (opts.onOverflow) {
    opts.onOverflow(ws, buffered);
    return false;
  }
  if (!warned.has(ws)) {
    warned.add(ws);
    const tag = opts.label ? `${opts.label} ` : "";
    (opts.warn ?? defaultWarn)(
      `[web] ${tag}backpressure: ${buffered} bytes queued (limit ${limit}) — closing ${CLOSE_BACKPRESSURE}`,
    );
  }
  try {
    ws.close(CLOSE_BACKPRESSURE, "backpressure");
  } catch {
    ws.terminate();
  }
  return false;
}

const guarded = new WeakSet<WebSocket>();
const hardened = new WeakSet<WebSocket>();

/**
 * Install both transport invariants on a freshly upgraded socket: the
 * backpressure rule in `send`, and pong tracking for the heartbeat sweep.
 * Called once per connection, before any handler can send.
 */
export function hardenSocket(ws: WebSocket, opts: SafeSendOptions = {}): void {
  guardOutbound(ws, opts);
  if (!hardened.has(ws)) {
    hardened.add(ws);
    trackLiveness(ws);
  }
}

/**
 * Install the backpressure rule into the socket itself, once, so every
 * existing `ws.send(...)` call site inherits it — 25 hand-edited call sites
 * would be 25 chances to miss one, and the streaming path is exactly where a
 * missed one is expensive. Idempotent; the original `send` is captured and
 * called directly, so it cannot recurse through the wrapper.
 */
function guardOutbound(ws: WebSocket, opts: SafeSendOptions = {}): void {
  if (guarded.has(ws)) return;
  guarded.add(ws);
  const rawSend = ws.send.bind(ws);
  // `ws.send` accepts (data, cb) and (data, sendOpts, cb); forward whatever the
  // caller passed so a future callback is not silently dropped by the wrapper.
  ws.send = ((...args: unknown[]) => {
    const cb = args.length > 1 ? args[args.length - 1] : undefined;
    if (!admit(ws, opts)) {
      if (typeof cb === "function")
        cb(new Error("backpressure: frame refused"));
      return;
    }
    try {
      (rawSend as (...a: unknown[]) => void)(...args);
    } catch (err) {
      if (typeof cb === "function") cb(err);
    }
  }) as WebSocket["send"];
}

function defaultWarn(message: string): void {
  // Imported lazily: this module is unit-tested with the logger out of the way.
  process.stderr.write(message + "\n");
}

/** Mark a freshly upgraded socket as live and keep it marked on every pong. */
function trackLiveness(ws: WebSocket): void {
  strikes.delete(ws);
  ws.on("pong", () => strikes.delete(ws));
}

export interface HeartbeatOptions {
  intervalMs?: number;
  /** Injectable scheduler so tests do not race a real timer. */
  schedule?: (fn: () => void, ms: number) => ReturnType<typeof setInterval>;
  cancel?: (handle: ReturnType<typeof setInterval>) => void;
  warn?: (message: string) => void;
}

/**
 * Sweep live sockets: ping the ones that answered last round, terminate the
 * ones that did not. Returns a stop function; the interval is unref'd so it
 * never keeps the process alive on its own.
 */
export function startHeartbeat(
  wss: { clients: Set<WebSocket> },
  opts: HeartbeatOptions = {},
): () => void {
  const schedule =
    opts.schedule ??
    ((fn: () => void, ms: number) => {
      const handle = setInterval(fn, ms);
      // Do not hold the event loop open just to ping.
      (handle as { unref?: () => void }).unref?.();
      return handle;
    });
  const cancel = opts.cancel ?? ((handle) => clearInterval(handle));
  const warn = opts.warn ?? defaultWarn;

  const sweep = () => {
    let terminated = 0;
    for (const ws of wss.clients) {
      const missed = strikes.get(ws) ?? 0;
      if (missed >= MISSES_BEFORE_TERMINATE) {
        strikes.delete(ws);
        warned.delete(ws);
        terminated += 1;
        try {
          ws.terminate();
        } catch {
          /* already gone */
        }
        continue;
      }
      strikes.set(ws, missed + 1);
      try {
        ws.ping();
      } catch {
        // A socket that cannot even accept a ping frame is dead; the next
        // sweep terminates it rather than racing the close here.
      }
    }
    if (terminated > 0) {
      warn(`[web] heartbeat terminated ${terminated} unresponsive socket(s)`);
    }
  };

  const handle = schedule(sweep, opts.intervalMs ?? HEARTBEAT_INTERVAL_MS);
  return () => cancel(handle);
}
