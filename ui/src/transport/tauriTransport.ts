import { classifyClose, hintFor, labelFor } from "./closeCodes";
import { planReconnect } from "./reconnect";
import type {
  FrameListener,
  Transport,
  TransportCloseInfo,
  TransportState,
  TransportStateListener,
  WireFrame,
} from "./types";

/** Minimal shape of a Tauri `Channel` this transport needs. */
export interface TauriChannelLike {
  onmessage: ((message: unknown) => void) | null;
}

export type TauriInvoke = (
  command: string,
  args?: Record<string, unknown>,
) => Promise<unknown>;

export interface TauriTransportOptions {
  /** Names this connection's daemon bridge slot in the desktop shell, so
   * several transports (one per chat tab, plus control channels) coexist
   * instead of replacing each other. Omitted = the singleton slot. */
  connectionId?: string;
  /** Defaults to a lazy `@tauri-apps/api/core` import (never at import time,
   * so the web bundle and node tests can load this module safely). */
  invoke?: TauriInvoke;
  createChannel?: () => TauriChannelLike | Promise<TauriChannelLike>;
  schedule?: (callback: () => void, delayMs: number) => unknown;
  cancel?: (handle: unknown) => void;
  random?: () => number;
  onStateChange?: TransportStateListener;
  onClose?: (info: TransportCloseInfo) => void;
}

async function defaultInvoke(
  command: string,
  args?: Record<string, unknown>,
): Promise<unknown> {
  const core = await import("@tauri-apps/api/core");
  return core.invoke(command, args);
}

async function defaultChannel(): Promise<TauriChannelLike> {
  const core = await import("@tauri-apps/api/core");
  return new core.Channel<unknown>() as unknown as TauriChannelLike;
}

/**
 * Normalize one daemon frame to the `WireFrame` envelope: frames that carry
 * their own string `type` pass through; JSON-RPC notifications borrow their
 * `method` as the type, and id-bearing responses become `daemon-response`.
 */
export function toWireFrame(message: unknown): WireFrame | null {
  let value: unknown = message;
  if (typeof value === "string") {
    try {
      value = JSON.parse(value);
    } catch {
      return null;
    }
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const frame = value as Record<string, unknown>;
  if (typeof frame.type === "string") return frame as WireFrame;
  if (typeof frame.method === "string") {
    return { ...frame, type: frame.method };
  }
  if ("id" in frame) return { ...frame, type: "daemon-response" };
  return null;
}

/**
 * Desktop transport (#1240): the same `Transport` seam as
 * `WebSocketTransport`, over Tauri commands to the Rust bridge
 * (`daemon_connect` / `daemon_send` / `daemon_close`). Inbound daemon
 * frames arrive on the connect `Channel`; outbound frames keep their
 * JSON-RPC shape, so responses correlate by `id` exactly like the web path.
 */
export class TauriTransport implements Transport {
  private channel: TauriChannelLike | null = null;
  private readonly frameListeners = new Set<FrameListener>();
  private readonly stateListeners = new Set<TransportStateListener>();
  private readonly invokeCommand: TauriInvoke;
  private readonly schedule: (callback: () => void, delayMs: number) => unknown;
  private readonly cancel: (handle: unknown) => void;
  private reconnectTimer: unknown = null;
  private attempts = 0;
  private currentState: TransportState = "idle";
  private manualClose = false;
  private generation = 0;

  constructor(private readonly options: TauriTransportOptions = {}) {
    this.invokeCommand = options.invoke ?? defaultInvoke;
    this.schedule =
      options.schedule ??
      ((callback, delayMs) => setTimeout(callback, delayMs));
    this.cancel =
      options.cancel ??
      ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  }

  get state(): TransportState {
    return this.currentState;
  }

  onStateChange(listener: TransportStateListener): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }

  connect(): void {
    this.manualClose = false;
    this.clearTimer();
    if (this.currentState === "open" || this.currentState === "connecting") {
      return;
    }
    void this.open("connecting");
  }

  send(frame: WireFrame | string): void {
    if (this.currentState !== "open") {
      throw new Error(
        "Cannot send because the transport is not open. To fix, wait for open or call retry().",
      );
    }
    let payload: unknown = frame;
    if (typeof frame === "string") {
      try {
        payload = JSON.parse(frame);
      } catch {
        throw new Error(
          "Cannot send because the frame is not valid JSON. To fix, send a JSON-RPC frame object.",
        );
      }
    }
    // Web-shaped frames address the daemon by `type`; the bridge speaks
    // JSON-RPC `method`. A frame carrying an explicit method wins.
    if (
      payload !== null &&
      typeof payload === "object" &&
      !Array.isArray(payload) &&
      typeof (payload as Record<string, unknown>).method !== "string" &&
      typeof (payload as Record<string, unknown>).type === "string"
    ) {
      const typed = payload as Record<string, unknown>;
      payload = { ...typed, method: typed.type };
    }
    void this.invokeCommand(
      "daemon_send",
      this.withConnectionId({ frame: payload }),
    ).catch(() => {
      this.handleDisconnect("daemon_send failed");
    });
  }

  onFrame(listener: FrameListener): () => void {
    this.frameListeners.add(listener);
    return () => this.frameListeners.delete(listener);
  }

  /** Clear a reconnecting/exhausted state and try once more (operator Retry). */
  retry(): void {
    if (this.currentState === "open" || this.currentState === "connecting") {
      return;
    }
    this.manualClose = false;
    this.attempts = 0;
    this.clearTimer();
    void this.open("connecting");
  }

  close(): void {
    this.manualClose = true;
    this.generation += 1;
    this.clearTimer();
    this.channel = null;
    void this.invokeCommand(
      "daemon_close",
      this.options.connectionId
        ? { connectionId: this.options.connectionId }
        : undefined,
    ).catch(() => {
      // The bridge may already be gone; closing locally is enough.
    });
    this.setState("closed");
  }

  private withConnectionId(
    args: Record<string, unknown>,
  ): Record<string, unknown> {
    return this.options.connectionId
      ? { ...args, connectionId: this.options.connectionId }
      : args;
  }

  private async open(state: "connecting" | "reconnecting"): Promise<void> {
    this.setState(state);
    const generation = ++this.generation;
    try {
      const channel = this.options.createChannel
        ? await this.options.createChannel()
        : await defaultChannel();
      if (generation !== this.generation || this.manualClose) return;
      channel.onmessage = (message) => {
        if (generation !== this.generation) return;
        const frame = toWireFrame(message);
        if (!frame) return;
        for (const listener of [...this.frameListeners]) listener(frame);
      };
      this.channel = channel;
      await this.invokeCommand(
        "daemon_connect",
        this.withConnectionId({ onFrame: channel }),
      );
    } catch (error) {
      if (generation !== this.generation || this.manualClose) return;
      this.handleDisconnect(
        error instanceof Error ? error.message : String(error),
        true,
      );
      return;
    }
    if (generation !== this.generation || this.manualClose) return;
    this.attempts = 0;
    this.setState("open");
  }

  private handleDisconnect(reason: string, force = false): void {
    if (this.manualClose) {
      this.setState("closed");
      return;
    }
    // One disconnect, one reconnect timer: a second send failure landing
    // while already reconnecting must not fork a parallel connect attempt.
    // A failed open() passes force — it runs in "connecting" by definition.
    if (
      !force &&
      (this.currentState === "reconnecting" ||
        this.currentState === "exhausted" ||
        this.currentState === "connecting")
    ) {
      return;
    }
    this.generation += 1;
    this.channel = null;
    const terminal = classifyClose(1006, reason) === "terminal";
    const info: TransportCloseInfo = {
      code: 1006,
      reason,
      terminal,
      label: labelFor(1006, reason),
      hint: hintFor(1006, reason),
    };
    this.options.onClose?.(info);
    this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    this.attempts += 1;
    const plan = planReconnect(this.attempts, this.options.random);
    if (!plan) {
      this.setState("exhausted");
      return;
    }
    this.setState("reconnecting");
    this.reconnectTimer = this.schedule(() => {
      this.reconnectTimer = null;
      if (this.manualClose) return;
      void this.open("reconnecting");
    }, plan.delayMs);
  }

  private clearTimer(): void {
    if (this.reconnectTimer === null) return;
    this.cancel(this.reconnectTimer);
    this.reconnectTimer = null;
  }

  private setState(state: TransportState, detail?: TransportCloseInfo): void {
    if (this.currentState === state && !detail) return;
    this.currentState = state;
    for (const listener of [...this.stateListeners]) {
      listener(state, detail);
    }
    this.options.onStateChange?.(state, detail);
  }
}
