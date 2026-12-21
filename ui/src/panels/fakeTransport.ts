/**
 * Test double for the `Transport` seam (#1239 tests). Records sent
 * frames (parsed), fans emitted frames out to subscribers, and can
 * simulate a closed transport (`failSends`) exactly like the
 * WebSocketTransport send-throws contract.
 */
import type { FrameListener, Transport, WireFrame } from "../transport/types";

export class FakeTransport implements Transport {
  readonly sent: WireFrame[] = [];
  private readonly listeners = new Set<FrameListener>();
  failSends = 0;

  connect(): void {}
  close(): void {}
  send(frame: WireFrame | string): void {
    if (this.failSends > 0) {
      this.failSends--;
      throw new Error("transport not open");
    }
    const parsed =
      typeof frame === "string" ? (JSON.parse(frame) as WireFrame) : frame;
    this.sent.push(parsed);
  }
  onFrame(listener: FrameListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  emit(frame: WireFrame): void {
    for (const listener of [...this.listeners]) listener(frame);
  }
  listenerCount(): number {
    return this.listeners.size;
  }
}
