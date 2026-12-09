import * as net from "net";
import { StringDecoder } from "string_decoder";
import type {
  DisconnectHandler,
  IpcClientOptions,
  JsonRpcError,
  JsonRpcNotification,
  JsonRpcRequest,
  JsonRpcResponse,
  NotificationHandler,
} from "./protocol/types.js";
import type { IpcMethodMap, IpcMethodName } from "./protocol/methods.js";
import { toConnectPath } from "./platform.js";
import { createLogger } from "./logger.js";

const logger = createLogger("ipc-client");

export type { IpcClientOptions };

/**
 * Hard ceiling on one NDJSON frame (and on the reassembly buffer that holds
 * a partial frame) (#463). A peer that never emits a newline used to grow
 * the buffer without bound and OOM the *client*. 16 MiB dwarfs any
 * legitimate daemon frame (stream chunks, search results, deliverable
 * payloads) while bounding hostile or buggy peers.
 */
export const MAX_FRAME_BYTES = 16 * 1024 * 1024;

/**
 * RPC error response from the daemon. `code` is always present: this class
 * is only built from a JSON-RPC error response. `data` stays optional
 * because most error responses carry none. Timeout and disconnect
 * rejections are plain `Error`s, never this class, so callers that need
 * the code must narrow (`instanceof IpcRpcError` or duck-typing).
 *
 * Application codes arrive as the `JSONRPC_*` constants from `protocol.ts`.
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
  private socket: net.Socket | null = null;
  private disconnectHandled = true;
  private buffer = "";
  private decoder = new StringDecoder("utf-8");
  private nextId = 1;
  private readonly defaultTimeoutMs: number;
  /**
   * Connection generation (#463): bumped on every `connect()`, captured by
   * the per-socket closures. A late `close` from a replaced socket must not
   * null the healthy replacement or reject its pending requests, and the
   * reassembly buffer must not carry a dead peer's partial line into the
   * next connection.
   */
  private generation = 0;
  private pendingRequests = new Map<
    number | string,
    {
      resolve: (value: unknown) => void;
      reject: (error: Error) => void;
      timer: ReturnType<typeof setTimeout> | undefined;
    }
  >();
  private notificationHandlers = new Map<string, NotificationHandler[]>();
  private notificationQueues = new Map<string, Promise<void>>();
  private disconnectHandlers: DisconnectHandler[] = [];

  constructor(options: IpcClientOptions = {}) {
    this.defaultTimeoutMs = options.requestTimeoutMs ?? 30000;
  }

  /**
   * Connect to the daemon's local socket at the given path — a unix domain
   * socket file path on unix, or any daemon socket path on Windows (named
   * pipes: the path is mapped onto `\\.\pipe\kervan-<file_name>` via
   * `platform.toConnectPath`; identity on unix).
   */
  async connect(socketPath: string): Promise<void> {
    const connectPath = toConnectPath(socketPath);
    // New generation: the old socket's closures (if any) are now stale, and
    // a partial frame from the previous peer must not corrupt this one's
    // NDJSON framing (#463). Destroy any prior socket so its FD is not leaked.
    const myGeneration = ++this.generation;
    const prevSocket = this.socket;
    this.socket = null;
    this.disconnectHandled = true;
    this.rejectPendingRequests(new Error("Connection replaced"));
    this.notificationQueues.clear();
    prevSocket?.destroy();
    this.buffer = "";
    this.decoder = new StringDecoder("utf-8");
    return new Promise<void>((resolve, reject) => {
      const socket = net.createConnection(connectPath, () => {
        if (this.generation !== myGeneration) return;
        this.socket = socket;
        this.disconnectHandled = false;
        resolve();
      });

      socket.on("data", (data: Buffer) => {
        if (this.generation !== myGeneration) return;
        this.handleData(data);
      });

      socket.on("error", (err: Error) => {
        if (this.generation !== myGeneration) return;
        if (!this.socket) {
          // Connection failed during initial connect
          reject(err);
        }
        // For established connections, errors will trigger 'close'
      });

      socket.on("close", () => {
        if (this.generation !== myGeneration) return;
        this.socket = null;
        this.handleDisconnect(new Error("Connection closed"));
      });
    });
  }

  /**
   * Send a JSON-RPC 2.0 request and wait for the matching response.
   * @param method - The RPC method name
   * @param params - Optional parameters
   * @param timeoutMs - Request timeout in milliseconds; `0` disables.
   *   Defaults to the client's `requestTimeoutMs` option (30s unless configured).
   * @returns The result field from the JSON-RPC response
   * @throws Error if the response contains an error, the request times out, or the connection is lost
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

    const line = JSON.stringify(request) + "\n";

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

  /**
   * Send a JSON-RPC 2.0 notification (fire-and-forget, no response expected).
   */
  notify(method: string, params?: unknown): void {
    if (!this.socket) {
      throw new Error("Not connected");
    }

    const notification: JsonRpcNotification = {
      jsonrpc: "2.0",
      method,
      ...(params !== undefined && { params }),
    };

    const line = JSON.stringify(notification) + "\n";
    this.socket.write(line);
  }

  /**
   * Register a handler for notifications with the given method name.
   * @returns An unsubscribe function that removes this handler
   */
  onNotification(method: string, handler: NotificationHandler): () => void {
    const handlers = this.notificationHandlers.get(method) ?? [];
    handlers.push(handler);
    this.notificationHandlers.set(method, handlers);

    return () => {
      const current = this.notificationHandlers.get(method);
      if (current) {
        const idx = current.indexOf(handler);
        if (idx !== -1) {
          current.splice(idx, 1);
        }
        if (current.length === 0) {
          this.notificationHandlers.delete(method);
        }
      }
    };
  }

  /**
   * Wait for queued notification handlers to finish running.
   * When `method` is provided, awaits only that method's queue; otherwise
   * awaits all active notification queues.
   */
  async flushNotifications(method?: string): Promise<void> {
    if (method !== undefined) {
      await (this.notificationQueues.get(method) ?? Promise.resolve());
      return;
    }
    await Promise.all(this.notificationQueues.values());
  }

  /**
   * Register a handler invoked when the connection closes (remote close or
   * error). Fires on every disconnect, including after `disconnect()`.
   */
  onDisconnect(handler: DisconnectHandler): void {
    this.disconnectHandlers.push(handler);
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
    this.notificationQueues.clear();
    return new Promise<void>((resolve) => {
      this.handleDisconnect(new Error("Client disconnected"));
      if (this.socket) {
        const socket = this.socket;
        this.socket = null;
        socket.end(() => resolve());
      } else {
        resolve();
      }
    });
  }

  /**
   * Handle incoming data from the socket.
   * Implements NDJSON framing: buffer data, split by newlines,
   * process complete lines, keep partial lines in buffer.
   *
   * A peer that streams more than MAX_FRAME_BYTES without a newline is a
   * protocol violation: destroy the connection and reject every pending
   * request instead of growing the buffer without bound (#463).
   */
  private handleData(data: Buffer): void {
    this.buffer += this.decoder.write(data);

    let newlineIdx: number;
    while ((newlineIdx = this.buffer.indexOf("\n")) !== -1) {
      const line = this.buffer.slice(0, newlineIdx).trim();
      this.buffer = this.buffer.slice(newlineIdx + 1);

      if (line.length > 0) {
        this.handleMessage(line);
      }
    }

    if (this.buffer.length > MAX_FRAME_BYTES) {
      const len = this.buffer.length;
      const socket = this.socket;
      this.socket = null;
      this.buffer = "";
      this.decoder = new StringDecoder("utf-8");
      socket?.destroy(
        new Error(
          `Protocol error: peer sent ${len} bytes without a newline (frame cap ${MAX_FRAME_BYTES})`,
        ),
      );
      this.handleDisconnect(
        new Error(
          `Protocol error: unbounded frame from peer exceeded ${MAX_FRAME_BYTES} bytes`,
        ),
      );
    }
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
      const reply: JsonRpcResponse = {
        jsonrpc: "2.0",
        id: parsed.id as number | string,
        error: {
          code: -32601,
          message: `Method not found: ${parsed.method}`,
        },
      };
      this.socket?.write(JSON.stringify(reply) + "\n");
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
      const method = parsed.method;
      const handlers = this.notificationHandlers.get(method);
      if (handlers && handlers.length > 0) {
        const snapshot = [...handlers];
        const prev = this.notificationQueues.get(method) ?? Promise.resolve();
        const next = prev.then(async () => {
          for (const handler of snapshot) {
            try {
              await handler(parsed.params);
            } catch (err) {
              const msg = err instanceof Error ? err.message : String(err);
              logger.error(`notification handler for ${method} threw: ${msg}`);
            }
          }
        });
        this.notificationQueues.set(method, next);
      }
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
  private handleDisconnect(error: Error): void {
    if (this.disconnectHandled) return;
    this.disconnectHandled = true;
    this.rejectPendingRequests(error);

    for (const handler of this.disconnectHandlers) {
      try {
        handler(error);
      } catch {
        // Disconnect handlers should not throw, but don't let one break others
      }
    }
  }
}
