/** Minimal frame envelope shared by every browser/gateway transport. */
export type WireFrame = { type: string } & Record<string, unknown>;

export type FrameListener = (frame: WireFrame) => void;

export type TransportState =
  | "idle"
  | "connecting"
  | "open"
  | "reconnecting"
  | "parked"
  | "exhausted"
  | "closed";

export type TransportCloseInfo = {
  code: number;
  reason: string;
  terminal: boolean;
  label: string;
  hint: string;
};

export type TransportStateListener = (
  state: TransportState,
  detail?: TransportCloseInfo,
) => void;

/**
 * Platform seam: WebUI uses `WebSocketTransport`, Desktop will supply its IPC
 * transport without changing callers above this interface (#1240).
 */
export interface Transport {
  connect(): void;
  send(frame: WireFrame | string): void;
  onFrame(listener: FrameListener): () => void;
  close(): void;
}
