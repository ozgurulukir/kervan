/**
 * Stateful raw-transport test double for the gateway protocol tests:
 * records sent daemon frames, opens synchronously on connect, and lets
 * tests deliver responses/notifications in daemon wire shape.
 */
import type { StatefulTransport } from "./rawRequester";
import type {
  FrameListener,
  TransportCloseInfo,
  TransportState,
  TransportStateListener,
  WireFrame,
} from "./types";

export class FakeRawTransport implements StatefulTransport {
  state: TransportState = "idle";
  readonly sent: WireFrame[] = [];
  private readonly frameListeners = new Set<FrameListener>();
  private readonly stateListeners = new Set<TransportStateListener>();

  constructor(readonly connectionId?: string) {}

  connect(): void {
    this.setState("connecting");
    this.setState("open");
  }

  retry(): void {
    this.connect();
  }

  close(): void {
    this.setState("closed");
  }

  send(frame: WireFrame | string): void {
    if (this.state !== "open") throw new Error("transport not open");
    const parsed =
      typeof frame === "string" ? (JSON.parse(frame) as WireFrame) : frame;
    this.sent.push(parsed);
  }

  onFrame(listener: FrameListener): () => void {
    this.frameListeners.add(listener);
    return () => this.frameListeners.delete(listener);
  }

  onStateChange(listener: TransportStateListener): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }

  setState(state: TransportState, detail?: TransportCloseInfo): void {
    this.state = state;
    for (const listener of [...this.stateListeners]) listener(state, detail);
  }

  deliver(frame: unknown): void {
    for (const listener of [...this.frameListeners]) {
      listener(frame as WireFrame);
    }
  }

  requestFor(method: string): WireFrame | undefined {
    return [...this.sent].reverse().find((frame) => frame.method === method);
  }

  respondTo(method: string, result: unknown): void {
    const request = this.requestFor(method);
    if (!request) throw new Error(`no pending ${method} request`);
    this.deliver({ id: request.id, result });
  }

  respondErrorTo(method: string, error: unknown): void {
    const request = this.requestFor(method);
    if (!request) throw new Error(`no pending ${method} request`);
    this.deliver({ id: request.id, error });
  }

  notify(method: string, params: unknown): void {
    this.deliver({ method, params });
  }
}

/** Let queued microtasks (handshake steps, promise chains) settle. */
export async function flush(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
  await new Promise((resolve) => setTimeout(resolve, 0));
}
