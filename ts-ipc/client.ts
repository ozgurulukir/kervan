import { StringDecoder } from "string_decoder";
import {
  ConnectLifecycle,
  DEFAULT_CONNECT_TIMEOUT_MS,
  DEFAULT_TIMERS,
  defaultSocketFactory,
  wireAttempt,
  type ConnectAttempt,
  type IpcClientOptions,
  type IpcClientTimers,
  type IpcSocketFactory,
  type IpcSocketLike,
} from "./clientConnect.js";
import { NotificationDispatch } from "./clientNotifications.js";
import type {
  DisconnectHandler,
  JsonRpcError,
  JsonRpcNotification,
  JsonRpcRequest,
  JsonRpcResponse,
  NotificationHandler,
} from "./protocol/types.js";
import type { IpcMethodMap, IpcMethodName } from "./protocol/methods.js";
import { toConnectPath } from "./platform.js";
export type { IpcClientOptions };

/** Shared UTF-8-byte NDJSON cap for inbound and outbound frames (#1190). */
export const MAX_FRAME_BYTES = 64 * 1024 * 1024;

/** Encode an outbound frame, refusing an oversized write before any emit (#1190). */
function encodeFrameBytes(value: object): Buffer {
  const bytes = Buffer.from(JSON.stringify(value) + "\n", "utf8");
  // The newline is a delimiter, not frame content; Rust excludes it too.
  if (bytes.length - 1 > MAX_FRAME_BYTES) {
    throw new Error(`Frame exceeds the ${MAX_FRAME_BYTES}-byte IPC cap`);
  }
  return bytes;
}

/**
 * RPC error response from the daemon. Timeout, disconnect and frame-cap
 * rejections are plain `Error`s; application codes come from `protocol.ts`.
 */
export class IpcRpcError extends Error implements JsonRpcError {
  readonly code: number;
  readonly data?: unknown;

  constructor(message: string, code: number, data?: unknown) {
    super(message);
    this.name = "IpcRpcError";
    this.code = code;
    this.data = data;
  }
}

export class IpcClient {
  private socket: IpcSocketLike | null = null;
  /** Generation whose disconnect handlers have already fired, if any. */
  private disconnectedGeneration = -1;
  /** Handlers fired (any path) since the last connect(); disconnect() must not re-fire (#1503). */
  private disconnectNotified = false;
  private buffer = "";
  // Raw chunks awaiting a newline: joining only when a frame completes
  // avoids O(n^2) copying while a large frame streams in (#1190 review).
  private pendingChunks: Buffer[] = [];
  private pendingLength = 0;
  private decoder = new StringDecoder("utf-8");
  private nextId = 1;
  private readonly defaultTimeoutMs: number;
  private readonly connectTimeoutMs: number;
  private readonly socketFactory: IpcSocketFactory;
  private readonly timers: IpcClientTimers;
  /** Generation #463/#1191: bumped per attempt; late socket events are fenced. */
  private readonly connectLifecycle = new ConnectLifecycle();
  private pendingRequests = new Map<
    number | string,
    {
      resolve: (value: unknown) => void;
      reject: (error: Error) => void;
      timer: ReturnType<typeof setTimeout> | undefined;
    }
  >();
  private readonly notifications = new NotificationDispatch();
  private disconnectHandlers: DisconnectHandler[] = [];

  constructor(options: IpcClientOptions = {}) {
    this.defaultTimeoutMs = options.requestTimeoutMs ?? 30000;
    this.connectTimeoutMs =
      options.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS;
    this.socketFactory = options.socketFactory ?? defaultSocketFactory;
    this.timers = options.timers ?? DEFAULT_TIMERS;
  }

  /**
   * Connect to the daemon's local socket at the given path — a unix domain
   * socket file path on unix, or any daemon socket path on Windows (named
   * pipes: the path is mapped onto `\\.\pipe\kervan-<file_name>` via
   * `platform.toConnectPath`; identity on unix).
   *
   * A concurrent call supersedes the in-flight dial: the older promise is
   * rejected with "Connection replaced", its socket destroyed, and no late
   * callback from it can settle the newer promise (#1191).
   */
  async connect(socketPath: string): Promise<void> {
    const connectPath = toConnectPath(socketPath);
    return new Promise<void>((resolve, reject) => {
      let attempt!: ConnectAttempt;
      const failAttempt = (failed: ConnectAttempt, error: Error): void => {
        this.connectLifecycle.fail(failed, error);
        this.handleDisconnect(error, failed.generation);
      };
      this.disconnectNotified = false;
      attempt = this.connectLifecycle.begin({
        timeoutMs: this.connectTimeoutMs,
        timers: this.timers,
        resolve,
        reject,
        onFailed: failAttempt,
      });

      const previousSocket = this.socket;
      this.socket = null;
      previousSocket?.destroy();
      this.rejectPendingRequests(new Error("Connection replaced"));
      this.notifications.clearQueues();
      this.buffer = "";
      // #1190 frame-cap parity: reset the raw-chunk reassembly state too.
      this.pendingChunks = [];
      this.pendingLength = 0;
      this.decoder = new StringDecoder("utf-8");

      try {
        wireAttempt(
          attempt,
          this.socketFactory(connectPath),
          connectPath,
          {
            onConnected: (connected) => {
              this.socket = connected;
              this.connectLifecycle.succeed(attempt);
            },
            onData: (data) => this.handleData(data),
            onFailed: (error) => failAttempt(attempt, error),
            onClosed: (error) => {
              this.socket = null;
              this.connectLifecycle.invalidate();
              this.handleDisconnect(error, attempt.generation);
            },
          },
          (generation) => this.connectLifecycle.isCurrent(generation),
        );
      } catch (err) {
        failAttempt(
          attempt,
          err instanceof Error ? err : new Error(String(err)),
        );
      }
    });
  }

  /**
   * Send a JSON-RPC 2.0 request and wait for the matching response.
   * @param timeoutMs - `0` disables; defaults to `requestTimeoutMs` (30s).
   * @throws Error on an RPC error, timeout, oversized frame, or disconnect.
   */
  request<M extends keyof IpcMethodMap>(
    method: M,
    params?: IpcMethodMap[M]["params"],
    timeoutMs?: number,
  ): Promise<IpcMethodMap[M]["result"]>;
  request<T = unknown>(
    method: string,
    params?: unknown,
    timeoutMs?: number,
  ): Promise<T>;
  async request<T = unknown>(
    method: string,
    params?: unknown,
    timeoutMs: number = this.defaultTimeoutMs,
  ): Promise<T> {
    if (!this.socket) {
      throw new Error("Not connected");
    }

    const id = this.nextId++;
    const request: JsonRpcRequest = {
      jsonrpc: "2.0",
      method,
      ...(params !== undefined && { params }),
      id,
    };

    // Encode before registering the request: an oversized frame must reject
    // without emitting a byte or leaving a pending request behind (#1190).
    const line = encodeFrameBytes(request);

    return new Promise<T>((resolve, reject) => {
      const timer =
        timeoutMs > 0
          ? setTimeout(() => {
              this.pendingRequests.delete(id);
              reject(
                new Error(
                  `Request ${method} (id=${id}) timed out after ${timeoutMs}ms`,
                ),
              );
            }, timeoutMs)
          : undefined;

      this.pendingRequests.set(id, {
        resolve: resolve as (value: unknown) => void,
        reject,
        timer,
      });

      try {
        this.socket!.write(line);
      } catch (err) {
        this.pendingRequests.delete(id);
        if (timer) clearTimeout(timer);
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  /**
   * Send a strongly-typed JSON-RPC 2.0 request.
   * Parameter and result types are automatically inferred from `IpcMethodMap`.
   *
   * @param method - Strongly-typed RPC method name
   * @param args - Method parameters (omitted for void params) and optional timeout
   * @returns Typed response payload
   */
  async call<M extends IpcMethodName>(
    method: M,
    ...args: IpcMethodMap[M]["params"] extends void
      ? [params?: undefined, timeoutMs?: number]
      : [params: IpcMethodMap[M]["params"], timeoutMs?: number]
  ): Promise<IpcMethodMap[M]["result"]> {
    const [params, timeoutMs] = args;
    return this.request<IpcMethodMap[M]["result"]>(
      method as string,
      params,
      timeoutMs ?? this.defaultTimeoutMs,
    );
  }

  /** Send a JSON-RPC 2.0 notification (fire-and-forget, no response expected). */
  notify(method: string, params?: unknown): void {
    if (!this.socket) {
      throw new Error("Not connected");
    }

    const notification: JsonRpcNotification = {
      jsonrpc: "2.0",
      method,
      ...(params !== undefined && { params }),
    };

    this.socket.write(encodeFrameBytes(notification));
  }

  /**
   * Register a handler for notifications with the given method name.
   * @returns An unsubscribe function that removes this handler
   */
  onNotification(method: string, handler: NotificationHandler): () => void {
    return this.notifications.on(method, handler);
  }

  /**
   * Wait for queued notification handlers to finish running.
   * When `method` is provided, awaits only that method's queue; otherwise
   * awaits all active notification queues.
   */
  async flushNotifications(method?: string): Promise<void> {
    await this.notifications.flush(method);
  }

  /**
   * Register a handler invoked when the connection closes (remote close or
   * error, including a failed connect). Fires at most once per connection.
   * @returns An unsubscribe function, mirroring `onNotification`.
   */
  onDisconnect(handler: DisconnectHandler): () => void {
    this.disconnectHandlers.push(handler);
    return () => {
      const idx = this.disconnectHandlers.indexOf(handler);
      if (idx !== -1) this.disconnectHandlers.splice(idx, 1);
    };
  }

  /** Whether the socket is currently connected. */
  get connected(): boolean {
    return this.socket !== null;
  }

  /**
   * Gracefully disconnect from the socket.
   * Rejects all pending requests and cleans up resources.
   */
  async disconnect(): Promise<void> {
    this.notifications.clearQueues();
    this.connectLifecycle.supersede(new Error("Client disconnected"));
    const generation = this.connectLifecycle.generation;
    const socket = this.socket;
    this.socket = null;
    // `supersede` mints a new generation per call, so the per-generation guard
    // cannot dedupe repeat disconnects nor disconnect() after a remote close (#1503).
    if (!this.disconnectNotified) {
      this.handleDisconnect(new Error("Client disconnected"), generation);
    }
    if (!socket) return;
    return new Promise<void>((resolve) => {
      try {
        socket.end(() => resolve());
      } catch {
        resolve();
      }
    });
  }

  /** NDJSON framing over raw socket bytes; the cap counts UTF-8 bytes. */
  private handleData(data: Buffer): void {
    // Keep partial bytes across data events: StringDecoder alone cannot feed
    // a codepoint split between events into the next frame scan (#1190).
    // Chunks are joined only when a newline arrives, so a frame streamed in
    // many small chunks is copied once, not once per chunk (#1190 review).
    this.pendingChunks.push(data);
    this.pendingLength += data.length;
    if (this.pendingLength > MAX_FRAME_BYTES) {
      this.rejectOversizedFrame(this.pendingLength, false);
      return;
    }
    if (!data.includes(0x0a)) return; // no complete frame yet

    const joined =
      this.pendingChunks.length === 1
        ? this.pendingChunks[0]
        : Buffer.concat(this.pendingChunks, this.pendingLength);
    this.pendingChunks = [];
    this.pendingLength = 0;
    let start = 0;
    let newline: number;
    while ((newline = joined.indexOf(0x0a, start)) !== -1) {
      const length = newline - start;
      if (length > MAX_FRAME_BYTES) {
        this.rejectOversizedFrame(length, true);
        return;
      }
      this.buffer += this.decoder.write(joined.subarray(start, newline));
      const line = this.buffer.trim();
      this.buffer = "";
      this.decoder = new StringDecoder("utf-8");
      if (line.length > 0) this.handleMessage(line);
      start = newline + 1;
    }
    if (start < joined.length) {
      this.pendingChunks.push(joined.subarray(start));
      this.pendingLength = joined.length - start;
      if (this.pendingLength > MAX_FRAME_BYTES) {
        this.rejectOversizedFrame(this.pendingLength, false);
      }
    }
  }

  /** Destroy the peer and reject pending requests on an oversized frame. */
  private rejectOversizedFrame(bytes: number, terminated: boolean): void {
    const socket = this.socket;
    this.socket = null;
    this.connectLifecycle.invalidate();
    this.buffer = "";
    this.pendingChunks = [];
    this.pendingLength = 0;
    this.decoder = new StringDecoder("utf-8");
    socket?.destroy(
      new Error(
        `Protocol error: peer sent ${bytes} bytes ${terminated ? "in a frame" : "without a newline"} (frame cap ${MAX_FRAME_BYTES})`,
      ),
    );
    this.handleDisconnect(
      new Error(
        `Protocol error: peer frame exceeded ${MAX_FRAME_BYTES} bytes (got ${bytes})`,
      ),
      this.connectLifecycle.generation,
    );
  }

  /**
   * Parse a complete JSON line and route it to the appropriate handler:
   * - If it has an 'id' field, it's a response to a pending request
   * - If it has a 'method' field (no 'id'), it's a notification
   */
  private handleMessage(json: string): void {
    let raw: unknown;
    try {
      raw = JSON.parse(json);
    } catch {
      // Ignore malformed JSON lines
      return;
    }
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return;
    }
    const parsed = raw as Record<string, unknown>;

    // A frame carrying BOTH `id` and `method` is a server→client request, not
    // a response. We expose no callable methods, so answer -32601 instead of
    // silently dropping it (which would hang the caller forever).
    if (
      "id" in parsed &&
      parsed.id != null &&
      "method" in parsed &&
      typeof parsed.method === "string"
    ) {
      // The method name is peer-controlled and may be near the frame cap;
      // truncating it keeps the -32601 reply itself under the cap so the
      // encode cannot throw inside the socket data handler (#1190 review).
      const method = String(parsed.method).slice(0, 256);
      const reply: JsonRpcResponse = {
        jsonrpc: "2.0",
        id: parsed.id as number | string,
        error: {
          code: -32601,
          message: `Method not found: ${method}`,
        },
      };
      try {
        this.socket?.write(encodeFrameBytes(reply));
      } catch {
        // An oversized id can still overflow the cap: drop the reply rather
        // than crashing the client process with an uncaught encode error.
      }
      return;
    }

    // Check if this is a response (has 'id' and either 'result' or 'error')
    if ("id" in parsed && parsed.id != null) {
      const id = parsed.id as number | string;
      const pending = this.pendingRequests.get(id);
      if (pending) {
        this.pendingRequests.delete(id);
        if (pending.timer) clearTimeout(pending.timer);

        if ("error" in parsed && parsed.error) {
          const err = parsed.error as {
            code: number;
            message: string;
            data?: unknown;
          };
          pending.reject(new IpcRpcError(err.message, err.code, err.data));
        } else {
          pending.resolve(parsed.result);
        }
      }
      return;
    }

    // Notifications (has 'method', no 'id'); serialize per method (#677/#678).
    if ("method" in parsed && typeof parsed.method === "string") {
      this.notifications.dispatch(parsed.method, parsed.params);
    }
  }

  /**
   * Reject and clear all pending requests and their timers.
   */
  private rejectPendingRequests(error: Error): void {
    for (const [, pending] of this.pendingRequests) {
      if (pending.timer) clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pendingRequests.clear();
  }

  /**
   * Clean up all pending requests on disconnect and notify handlers.
   */
  private handleDisconnect(error: Error, generation: number): void {
    if (this.disconnectedGeneration === generation) return;
    this.disconnectedGeneration = generation;
    this.disconnectNotified = true;
    this.rejectPendingRequests(error);

    // Snapshot: an unsubscribing handler must not skip the next one.
    for (const handler of [...this.disconnectHandlers]) {
      try {
        handler(error);
      } catch {
        // Disconnect handlers should not throw, but don't let one break others
      }
    }
  }
}
