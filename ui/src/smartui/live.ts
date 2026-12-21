/**
 * Level-3 live data bindings over Transport (#1238; successor of the
 * `smartui.js` dataset store).
 *
 * One store per transport: watch requests are deduped per path, the
 * snapshot and every pushed `update` fan out to subscribers, and the
 * last unsubscribe sends `unwatch` for the resolved path — Solid
 * components call it from `onCleanup`, so unmounting a live-bound
 * panel releases the gateway watcher immediately. A watch whose
 * transport is not yet open retries every 600 ms until the 8 s
 * deadline (first render races the socket), then rejects.
 *
 * Wire shapes (kervan-web `data_channel`): request
 * `{id, action:"data", op:"watch", path, tail?}`; replies
 * `{type:"data", id, op:"snapshot"|"error", path?, body?|message?}`;
 * pushes `{type:"data", id, op:"update", path, body}`; release
 * `{id, action:"data", op:"unwatch", path: resolved}`.
 */
import type { Transport, WireFrame } from "../transport/types";

export const DATA_TIMEOUT_MS = 8000;
export const DATA_RETRY_MS = 600;

export interface LiveTimers {
  setTimeout: (fn: () => void, ms: number) => unknown;
  clearTimeout: (handle: unknown) => void;
  setInterval: (fn: () => void, ms: number) => unknown;
  clearInterval: (handle: unknown) => void;
}

export interface DatasetStoreOptions {
  timeoutMs?: number;
  retryMs?: number;
  timers?: LiveTimers;
}

export interface DataSnapshot {
  path: string;
  body: unknown;
}

type Subscriber = (body: unknown, path: string) => void;

interface PendingRequest {
  resolve: (snap: DataSnapshot) => void;
  reject: (err: Error) => void;
  timer: unknown;
  iv: unknown;
  /** Requested (relative) path — the snapshot resolves it to absolute. */
  path: string;
}

interface DatasetEntry {
  requestedPath: string;
  resolved: string;
  value: unknown;
  hasValue: boolean;
  subscribers: Set<Subscriber>;
  watchInFlight: boolean;
}

const defaultTimers: LiveTimers = {
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
  setInterval: (fn, ms) => setInterval(fn, ms),
  clearInterval: (h) => clearInterval(h as ReturnType<typeof setInterval>),
};

export class DatasetStore {
  private readonly transport: Transport;
  private readonly timeoutMs: number;
  private readonly retryMs: number;
  private readonly timers: LiveTimers;
  private readonly datasets = new Map<string, DatasetEntry>();
  private readonly pending = new Map<string, PendingRequest>();
  private readonly detachFrameListener: () => void;
  private reqSeq = 0;
  private unwatchSeq = 0;
  private disposed = false;

  constructor(transport: Transport, opts: DatasetStoreOptions = {}) {
    this.transport = transport;
    this.timeoutMs = opts.timeoutMs ?? DATA_TIMEOUT_MS;
    this.retryMs = opts.retryMs ?? DATA_RETRY_MS;
    this.timers = opts.timers ?? defaultTimers;
    this.detachFrameListener = transport.onFrame((frame) =>
      this.onFrame(frame),
    );
  }

  /**
   * One-shot snapshot: send a watch for `path` and resolve with the
   * gateway's snapshot reply (`{path: resolved, body}`).
   */
  request(path: string, opts: { tail?: unknown } = {}): Promise<DataSnapshot> {
    return this.watch(path, opts);
  }

  /** Re-watch a path for a fresh snapshot (pollers' fallback refresh). */
  refresh(path: string, opts: { tail?: unknown } = {}): Promise<DataSnapshot> {
    return this.watch(path, opts);
  }

  /**
   * Subscribe to a dataset: ensures the watch, delivers the cached
   * value (if any) immediately, then every snapshot/update. Returns
   * the unsubscribe; the last one out sends `unwatch`.
   */
  subscribe(
    path: string,
    onUpdate: Subscriber,
    opts: { tail?: unknown } = {},
  ): () => void {
    const entry = this.ensureEntry(path);
    entry.subscribers.add(onUpdate);
    if (entry.hasValue) onUpdate(entry.value, entry.resolved);
    if (!entry.watchInFlight && !entry.hasValue) {
      void this.watch(path, opts).catch(() => {
        // Subscribers learn about failures via the next snapshot/update;
        // a failed initial watch leaves the panel on its loading state,
        // exactly like the vanilla renderer's rejected dataRequest.
      });
    }
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      entry.subscribers.delete(onUpdate);
      if (entry.subscribers.size === 0) {
        this.datasets.delete(path);
        this.sendUnwatch(entry.resolved);
      }
    };
  }

  /** Detach the frame listener and fail every pending request. */
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.detachFrameListener();
    for (const pending of this.pending.values()) {
      this.timers.clearTimeout(pending.timer);
      this.timers.clearInterval(pending.iv);
      pending.reject(
        new Error("data channel timeout (transport may not be ready)"),
      );
    }
    this.pending.clear();
    this.datasets.clear();
  }

  private ensureEntry(path: string): DatasetEntry {
    let entry = this.datasets.get(path);
    if (!entry) {
      entry = {
        requestedPath: path,
        resolved: path,
        value: undefined,
        hasValue: false,
        subscribers: new Set(),
        watchInFlight: false,
      };
      this.datasets.set(path, entry);
    }
    return entry;
  }

  private watch(path: string, opts: { tail?: unknown }): Promise<DataSnapshot> {
    const entry = this.ensureEntry(path);
    entry.watchInFlight = true;
    const id = "d" + ++this.reqSeq;
    return new Promise<DataSnapshot>((resolve, reject) => {
      const pending: PendingRequest = {
        resolve: (snap) => {
          entry.watchInFlight = false;
          resolve(snap);
        },
        reject: (err) => {
          entry.watchInFlight = false;
          reject(err);
        },
        timer: 0,
        iv: 0,
        path,
      };
      pending.timer = this.timers.setTimeout(() => {
        this.timers.clearInterval(pending.iv);
        if (this.pending.delete(id)) {
          pending.reject(
            new Error("data channel timeout (transport may not be ready)"),
          );
        }
      }, this.timeoutMs);
      this.pending.set(id, pending);
      const envelope = (): void => {
        const frame: Record<string, unknown> = {
          id,
          action: "data",
          op: "watch",
          path,
        };
        if (opts.tail !== undefined) frame.tail = opts.tail;
        try {
          // Stringified, byte-identical to the vanilla bridge: request
          // frames carry no `type` (the gateway dispatches on `action`).
          this.transport.send(JSON.stringify(frame));
        } catch {
          // Transport not open yet: the retry interval re-sends until
          // the deadline rejects (first render races socket open).
        }
      };
      envelope();
      pending.iv = this.timers.setInterval(envelope, this.retryMs);
    });
  }

  private onFrame(frame: WireFrame): void {
    if (this.disposed || frame.type !== "data") return;
    const id = String(frame.id ?? "");
    const pending = this.pending.get(id);
    if (pending) {
      this.timers.clearTimeout(pending.timer);
      this.timers.clearInterval(pending.iv);
      this.pending.delete(id);
      if (frame.op === "error") {
        pending.reject(new Error(String(frame.message || "data error")));
      } else {
        const snap: DataSnapshot = {
          path: String(frame.path ?? ""),
          body: frame.body,
        };
        // The snapshot resolves the requested relative path to the
        // gateway's absolute one — deliver through the pending
        // request's own entry (path matching alone cannot, since the
        // resolved form differs from the requested form).
        const entry = this.datasets.get(pending.path);
        if (entry) this.deliver(entry, snap.path, snap.body);
        pending.resolve(snap);
        return;
      }
    }
    if (frame.op === "error") return;
    if (frame.op === "update" || frame.op === "snapshot") {
      this.recordValue(String(frame.path ?? ""), frame.body);
    }
  }

  /** Record a pushed update: matches entries by their resolved path. */
  private recordValue(resolvedPath: string, body: unknown): void {
    for (const entry of this.datasets.values()) {
      if (entry.resolved !== resolvedPath) continue;
      this.deliver(entry, resolvedPath, body);
    }
  }

  /** Store a body on an entry and fan it out to subscribers. */
  private deliver(
    entry: DatasetEntry,
    resolvedPath: string,
    body: unknown,
  ): void {
    entry.resolved = resolvedPath || entry.resolved;
    entry.value = body;
    entry.hasValue = true;
    for (const sub of [...entry.subscribers]) sub(body, entry.resolved);
  }

  /** Fire-and-forget unwatch for a resolved path (best-effort). */
  private sendUnwatch(resolved: string): void {
    try {
      this.transport.send(
        JSON.stringify({
          id: "u" + ++this.unwatchSeq,
          action: "data",
          op: "unwatch",
          path: resolved,
        }),
      );
    } catch {
      // Transport closed: the gateway drops the watcher with the socket.
    }
  }
}
