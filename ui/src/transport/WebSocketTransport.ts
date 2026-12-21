import { classifyClose, hintFor, labelFor } from "./closeCodes";
import { parseWireFrame } from "./frames";
import { planReconnect } from "./reconnect";
import {
  defaultSocketFactory,
  type WebSocketLike,
  type WebSocketTransportOptions,
} from "./socket";
import type {
  FrameListener,
  Transport,
  TransportCloseInfo,
  TransportState,
  TransportStateListener,
  WireFrame,
} from "./types";

const OPEN = 1;

export class WebSocketTransport implements Transport {
  private socket: WebSocketLike | null = null;
  private readonly frameListeners = new Set<FrameListener>();
  private readonly stateListeners = new Set<TransportStateListener>();
  private readonly schedule: (callback: () => void, delayMs: number) => unknown;
  private readonly cancel: (handle: unknown) => void;
  private reconnectTimer: unknown = null;
  private attempts = 0;
  private currentState: TransportState = "idle";
  private terminalInfo: TransportCloseInfo | null = null;
  private manualClose = false;

  constructor(private readonly options: WebSocketTransportOptions) {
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

  get terminalClose(): TransportCloseInfo | null {
    return this.terminalInfo;
  }

  onStateChange(listener: TransportStateListener): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }

  connect(): void {
    this.manualClose = false;
    this.clearTimer();
    if (this.socket && this.socket.readyState <= OPEN) return;
    this.openSocket("connecting");
  }

  send(frame: WireFrame | string): void {
    const socket = this.socket;
    if (!socket || socket.readyState !== OPEN) {
      throw new Error(
        "Cannot send because the transport is not open. To fix, wait for open or call retry().",
      );
    }
    socket.send(typeof frame === "string" ? frame : JSON.stringify(frame));
  }

  onFrame(listener: FrameListener): () => void {
    this.frameListeners.add(listener);
    return () => this.frameListeners.delete(listener);
  }

  /** Clear a parked/exhausted state and try once more (operator Retry). */
  retry(): void {
    if (this.currentState === "open" || this.currentState === "connecting") {
      return;
    }
    this.manualClose = false;
    this.attempts = 0;
    this.terminalInfo = null;
    this.clearTimer();
    this.dropSocket();
    this.openSocket("connecting");
  }

  close(): void {
    this.manualClose = true;
    this.clearTimer();
    this.dropSocket();
    this.setState("closed");
  }

  private openSocket(state: "connecting" | "reconnecting"): void {
    this.terminalInfo = null;
    this.setState(state);
    let socket: WebSocketLike;
    try {
      const url =
        typeof this.options.url === "function"
          ? this.options.url()
          : this.options.url;
      socket = (this.options.createSocket ?? defaultSocketFactory)(url);
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.socket = socket;
    socket.onopen = () => {
      if (this.socket !== socket || this.manualClose) return;
      this.attempts = 0;
      this.setState("open");
    };
    socket.onmessage = (event) => {
      if (this.socket !== socket) return;
      const frame = parseWireFrame(event.data);
      if (!frame) return;
      for (const listener of [...this.frameListeners]) listener(frame);
    };
    socket.onerror = () => {
      // The close event carries the code/reason; keep a handler so browser
      // error events are not reported as unhandled.
    };
    socket.onclose = (event) => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.handleClose(event?.code ?? 1006, event?.reason ?? "");
    };
  }

  private handleClose(code: number, reason: string): void {
    if (this.manualClose) {
      this.setState("closed");
      return;
    }
    const terminal = classifyClose(code, reason) === "terminal";
    const info: TransportCloseInfo = {
      code,
      reason,
      terminal,
      label: labelFor(code, reason),
      hint: hintFor(code, reason),
    };
    this.options.onClose?.(info);
    if (terminal) {
      this.attempts = 0;
      this.terminalInfo = info;
      this.setState("parked", info);
      return;
    }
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
      this.openSocket("reconnecting");
    }, plan.delayMs);
  }

  private clearTimer(): void {
    if (this.reconnectTimer === null) return;
    this.cancel(this.reconnectTimer);
    this.reconnectTimer = null;
  }

  private dropSocket(): void {
    const socket = this.socket;
    this.socket = null;
    if (!socket) return;
    socket.onopen = null;
    socket.onmessage = null;
    socket.onclose = null;
    socket.onerror = null;
    try {
      socket.close();
    } catch {
      // A socket already closing needs no further action.
    }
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
