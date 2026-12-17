import * as net from "net";
import type { IpcClientOptions as BaseIpcClientOptions } from "./protocol/base.js";

/**
 * Upper bound on one `connect()` attempt. A daemon socket that accepts no
 * connection must not leave the caller's promise pending forever; `0` disables
 * the bound for callers that deliberately want an infinite dial.
 */
export const DEFAULT_CONNECT_TIMEOUT_MS = 10_000;

/**
 * The socket surface `IpcClient` needs. `net.Socket` satisfies it; tests pass a
 * fake so connection races and timeouts need neither a daemon nor real sleeps.
 */
export interface IpcSocketLike {
  on(event: "data", listener: (data: Buffer) => void): unknown;
  on(event: "error", listener: (error: Error) => void): unknown;
  on(event: "close", listener: () => void): unknown;
  connect(path: string, listener?: () => void): unknown;
  write(data: string | Buffer): unknown;
  end(callback?: () => void): unknown;
  destroy(error?: Error): unknown;
}

export type IpcSocketFactory = (path: string) => IpcSocketLike;

export interface IpcClientTimers {
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface IpcClientOptions extends BaseIpcClientOptions {
  connectTimeoutMs?: number;
  socketFactory?: IpcSocketFactory;
  timers?: IpcClientTimers;
}

export const DEFAULT_TIMERS: IpcClientTimers = {
  setTimeout: (callback, ms) => setTimeout(callback, ms),
  clearTimeout: (handle) =>
    clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** Only constructs the socket; the caller attaches handlers before dialing. */
export const defaultSocketFactory: IpcSocketFactory = (_path) =>
  new net.Socket();

function asError(value: unknown): Error {
  return value instanceof Error ? value : new Error(String(value));
}

function destroySocket(socket: IpcSocketLike, error?: Error): void {
  try {
    socket.destroy(error);
  } catch {
    // The socket is already unusable; the promise still has to settle.
  }
}

/**
 * One dial. The socket is attached synchronously (before `connect()` is
 * called), so a superseding attempt can destroy it even while the dial is in
 * flight. Every terminal path settles the promise exactly once.
 */
export class ConnectAttempt {
  socket: IpcSocketLike | null = null;
  connected = false;
  settled = false;
  private timer: unknown;

  constructor(
    readonly generation: number,
    private readonly timers: IpcClientTimers,
    timeoutMs: number,
    private readonly resolveConnect: () => void,
    private readonly rejectConnect: (error: Error) => void,
    private readonly onTimeout: (error: Error) => void,
  ) {
    if (timeoutMs > 0) {
      this.timer = this.timers.setTimeout(() => {
        this.onTimeout(new Error(`connect timed out after ${timeoutMs}ms`));
      }, timeoutMs);
    }
  }

  attachSocket(socket: IpcSocketLike): void {
    if (this.settled) {
      destroySocket(socket);
      return;
    }
    this.socket = socket;
  }

  markConnected(): void {
    this.connected = true;
  }

  succeed(): void {
    if (this.settled) return;
    this.settled = true;
    this.clearTimer();
    this.resolveConnect();
  }

  fail(error: Error): void {
    if (this.settled) return;
    this.settled = true;
    this.clearTimer();
    const socket = this.socket;
    this.socket = null;
    this.connected = false;
    if (socket) destroySocket(socket, error);
    this.rejectConnect(error);
  }

  private clearTimer(): void {
    if (this.timer !== undefined) {
      this.timers.clearTimeout(this.timer);
    }
    this.timer = undefined;
  }
}

export interface BeginAttemptOptions {
  timeoutMs: number;
  timers: IpcClientTimers;
  resolve: () => void;
  reject: (error: Error) => void;
  onFailed: (attempt: ConnectAttempt, error: Error) => void;
}

/**
 * Generation + single in-flight dial bookkeeping. A replacement rejects and
 * destroys the previous attempt before the new one exists, so no late callback
 * from a stale socket can settle (or hang) the new promise.
 */
export class ConnectLifecycle {
  private generationValue = 0;
  private inFlight: ConnectAttempt | null = null;

  get generation(): number {
    return this.generationValue;
  }

  begin(options: BeginAttemptOptions): ConnectAttempt {
    this.supersede(new Error("Connection replaced"));
    const attempt = new ConnectAttempt(
      this.generationValue,
      options.timers,
      options.timeoutMs,
      options.resolve,
      options.reject,
      (error) => options.onFailed(attempt, error),
    );
    this.inFlight = attempt;
    return attempt;
  }

  /** Cancel the in-flight dial (or invalidate a live one) without notifying handlers. */
  supersede(error: Error): void {
    this.generationValue++;
    const attempt = this.inFlight;
    this.inFlight = null;
    attempt?.fail(error);
  }

  fail(attempt: ConnectAttempt, error: Error): void {
    if (this.inFlight !== attempt) return;
    this.supersede(error);
  }

  succeed(attempt: ConnectAttempt): void {
    if (this.inFlight !== attempt) {
      attempt.fail(new Error("Connection replaced"));
      return;
    }
    this.inFlight = null;
    attempt.succeed();
  }

  /** Invalidate events from a socket that has already closed. */
  invalidate(): void {
    this.generationValue++;
  }

  isCurrent(generation: number): boolean {
    return generation === this.generationValue;
  }
}

export interface AttemptCallbacks {
  onConnected(socket: IpcSocketLike): void;
  onData(data: Buffer): void;
  onFailed(error: Error): void;
  onClosed(error: Error): void;
}

/** Attach every socket listener before dialing and route stale events away. */
export function wireAttempt(
  attempt: ConnectAttempt,
  socket: IpcSocketLike,
  path: string,
  callbacks: AttemptCallbacks,
  isCurrent: (generation: number) => boolean,
): void {
  attempt.attachSocket(socket);
  socket.on("data", (data) => {
    if (isCurrent(attempt.generation) && attempt.connected)
      callbacks.onData(data);
  });
  socket.on("error", (error) => {
    if (!isCurrent(attempt.generation) || attempt.connected) return;
    callbacks.onFailed(error);
  });
  socket.on("close", () => {
    if (!isCurrent(attempt.generation)) return;
    const error = new Error("Connection closed");
    if (attempt.connected) callbacks.onClosed(error);
    else callbacks.onFailed(error);
  });
  try {
    socket.connect(path, () => {
      if (!isCurrent(attempt.generation)) {
        attempt.fail(new Error("Connection replaced"));
        return;
      }
      if (attempt.connected || attempt.settled) return;
      attempt.markConnected();
      try {
        callbacks.onConnected(socket);
      } catch (err) {
        callbacks.onFailed(asError(err));
      }
    });
  } catch (err) {
    callbacks.onFailed(asError(err));
  }
}
