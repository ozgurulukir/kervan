/**
 * Request/response correlation over one raw daemon transport.
 *
 * The bridge carries responses and notifications on the same frame
 * stream; this helper owns the pending-request map for one connection
 * (main, control, or a short-lived trust-grant transport) and consumes
 * response frames by `id`. Notifications pass through untouched.
 */
import type {
  Transport,
  TransportState,
  TransportStateListener,
  WireFrame,
} from "./types";

/** A raw transport that also reports its connection state (TauriTransport). */
export type StatefulTransport = Transport & {
  state?: TransportState;
  onStateChange?: (listener: TransportStateListener) => () => void;
  retry?: () => void;
};

export interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
}

export class RawRequester {
  private readonly pending = new Map<string, PendingRequest>();
  private sequence = 0;

  constructor(
    private readonly transport: StatefulTransport,
    private readonly idPrefix: string,
  ) {}

  request(
    method: string,
    params: unknown,
    timeoutMs?: number,
  ): Promise<unknown> {
    const id = `${this.idPrefix}-${++this.sequence}`;
    return new Promise((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const entry: PendingRequest = {
        resolve: (value) => {
          if (timer) clearTimeout(timer);
          resolve(value);
        },
        reject: (error) => {
          if (timer) clearTimeout(timer);
          reject(error);
        },
      };
      this.pending.set(id, entry);
      if (timeoutMs !== undefined) {
        timer = setTimeout(() => {
          if (this.pending.delete(id)) {
            reject(new Error(`${method} timed out`));
          }
        }, timeoutMs);
      }
      try {
        // Raw daemon frames carry `method`, not the browser `type` tag.
        this.transport.send({ id, method, params } as unknown as WireFrame);
      } catch (error) {
        this.pending.delete(id);
        entry.reject(error);
      }
    });
  }

  /** Consume `frame` as a response when its id matches a pending request. */
  handleResponse(frame: WireFrame): boolean {
    const id = frame.id;
    if (typeof id !== "string" && typeof id !== "number") return false;
    const entry = this.pending.get(String(id));
    if (!entry) return false;
    this.pending.delete(String(id));
    if ("error" in frame && frame.error != null) entry.reject(frame.error);
    else entry.resolve(frame.result ?? null);
    return true;
  }

  rejectAll(error: unknown): void {
    for (const entry of this.pending.values()) entry.reject(error);
    this.pending.clear();
  }

  get size(): number {
    return this.pending.size;
  }
}
