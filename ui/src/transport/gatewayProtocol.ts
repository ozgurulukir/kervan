/**
 * Gateway-protocol transport for the desktop bridge (#1240).
 *
 * Wraps a raw daemon `Transport` (TauriTransport) and speaks the browser
 * dialect the shared UI already uses against `kervan-web`: `{action: …}`
 * frames in, `{type: …}` frames out. The daemon requires an `initialize`
 * handshake as the first request on every connection, so this transport
 * performs it (per-connection cwd/session), synthesizes the browser
 * `init` frame, filters `stream/event` notifications to this
 * connection's `client_id`, and routes abort/permission RPCs over a
 * dedicated control connection when one is supplied (the daemon's
 * per-connection loop is serial, so a turn parked on the main connection
 * must not block them — same split as the web gateway).
 */
import {
  handleGatewayAction,
  type GatewayActionContext,
  type TrustChoice,
  type TrustPending,
} from "./gatewayActions";
import { ControlChannel } from "./gatewayControl";
import { performHandshake } from "./gatewayInit";
import {
  PermissionTracker,
  streamDisposition,
  translateNotification,
} from "./gatewayStream";
import { resolveTrustFlow, trustCardFrame } from "./gatewayTrust";
import { RawRequester, type StatefulTransport } from "./rawRequester";
import type {
  FrameListener,
  Transport,
  TransportState,
  TransportStateListener,
  WireFrame,
} from "./types";

export type { StatefulTransport };

export interface GatewayProtocolOptions {
  /** Handshake params; defaults to the home session (daemon substitutes
   * its private workspace cwd). `false` skips the handshake entirely. */
  initialize?: { cwd: string; sharedSessionId: string } | false;
  /** Cwd echoed in the synthesized `init` frame (the tab key for chat). */
  frameCwd?: string;
  /** Raw control transport for abort/permission (own initialize). */
  control?: StatefulTransport;
  /** Builds a short-lived raw transport for the trust-grant handshake. */
  createGrantTransport?: () => StatefulTransport;
  probeTimeoutMs?: number;
}

const PERMISSION_TRACKER_CAP = 256;

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

export class GatewayProtocolTransport implements Transport {
  private readonly frameListeners = new Set<FrameListener>();
  private readonly stateListeners = new Set<TransportStateListener>();
  private readonly permissions = new PermissionTracker(PERMISSION_TRACKER_CAP);
  private readonly mainRequests: RawRequester;
  private readonly controlChannel: ControlChannel;
  private currentState: TransportState = "idle";
  private ownClientId: number | null = null;
  private initialized = false;
  private trustPending: TrustPending | null = null;
  private inFlightTurns = 0;
  private manualClose = false;
  private generation = 0;
  private readonly initParams: { cwd: string; sharedSessionId: string } | false;

  constructor(
    private readonly raw: StatefulTransport,
    private readonly options: GatewayProtocolOptions = {},
  ) {
    this.initParams =
      options.initialize === false
        ? false
        : (options.initialize ?? { cwd: "", sharedSessionId: "home" });
    this.mainRequests = new RawRequester(raw, "k");
    this.controlChannel = new ControlChannel(
      options.control ?? null,
      this.initParams,
    );
    raw.onFrame((frame) => this.routeFrame(frame, true));
    raw.onStateChange?.((state) => this.onRawState(state));
  }

  get state(): TransportState {
    return this.currentState;
  }

  onStateChange(listener: TransportStateListener): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }

  onFrame(listener: FrameListener): () => void {
    this.frameListeners.add(listener);
    return () => this.frameListeners.delete(listener);
  }

  connect(): void {
    this.manualClose = false;
    this.raw.connect();
    this.controlChannel.connect();
  }

  retry(): void {
    this.manualClose = false;
    if (this.raw.retry) this.raw.retry();
    else this.raw.connect();
    this.controlChannel.retry();
  }

  close(): void {
    this.manualClose = true;
    this.generation += 1;
    this.initialized = false;
    this.ownClientId = null;
    this.trustPending = null;
    this.mainRequests.rejectAll(new Error("Transport closed"));
    this.controlChannel.close();
    this.raw.close();
    this.setState("closed");
  }

  send(frame: WireFrame | string): void {
    let value: unknown = frame;
    if (typeof frame === "string") {
      try {
        value = JSON.parse(frame);
      } catch {
        this.emit({ type: "error", message: "malformed frame" });
        return;
      }
    }
    const action = asRecord(value);
    if (Object.keys(action).length === 0 && !("action" in action)) {
      this.emit({ type: "error", message: "malformed frame" });
      return;
    }
    if (this.currentState !== "open") {
      throw new Error(
        "Cannot send because the transport is not open. To fix, wait for open or call retry().",
      );
    }
    if (this.trustPending && action.action !== "trustDecision") return;
    handleGatewayAction(this.context(), action);
  }

  private context(): GatewayActionContext {
    return {
      requestMain: (method, params) =>
        this.mainRequests.request(method, params),
      requestControl: (method, params) => this.requestControl(method, params),
      emit: (frame) => this.emit(frame),
      trackPermission: (id, name) => this.permissions.track(id, name),
      takePermission: (id) => this.permissions.take(id),
      beginTurn: () => {
        this.inFlightTurns += 1;
      },
      endTurn: () => {
        this.inFlightTurns = Math.max(0, this.inFlightTurns - 1);
      },
      resolveTrust: (choice) => {
        void this.resolveTrust(choice);
      },
    };
  }

  private requestControl(method: string, params: unknown): Promise<unknown> {
    return this.controlChannel.request(method, params, () =>
      this.mainRequests.request(method, params),
    );
  }

  private onRawState(state: TransportState): void {
    if (this.manualClose) return;
    if (state === "open") {
      void this.handshake();
      return;
    }
    if (state === "connecting" || state === "reconnecting") {
      // Invalidate any in-flight handshake: its initialize request is
      // about to be rejected by the drop below, and the fresh handshake
      // on the next "open" owns the outcome (no error frame, no close).
      this.generation += 1;
      this.initialized = false;
      this.ownClientId = null;
      this.trustPending = null;
      this.mainRequests.rejectAll(new Error("Connection dropped"));
      this.setState(state);
      return;
    }
    if (state === "exhausted" || state === "closed") {
      this.generation += 1;
      this.initialized = false;
      this.mainRequests.rejectAll(new Error("Connection dropped"));
      this.setState(state);
    }
  }

  private async handshake(): Promise<void> {
    const generation = ++this.generation;
    if (this.initParams === false) {
      this.initialized = true;
      this.setState("open");
      return;
    }
    await performHandshake({
      requestMain: (method, params, timeoutMs) =>
        this.mainRequests.request(method, params, timeoutMs),
      cwd: this.initParams.cwd,
      sharedSessionId: this.initParams.sharedSessionId,
      frameCwd: this.options.frameCwd ?? this.initParams.cwd,
      probeTimeoutMs: this.options.probeTimeoutMs ?? 3000,
      isStale: () => generation !== this.generation || this.manualClose,
      emit: (frame) => this.emit(frame),
      onOpen: (clientId) => {
        this.ownClientId = clientId;
        this.initialized = true;
        this.setState("open");
      },
      onTrust: (pending) => {
        this.trustPending = pending;
        this.setState("open");
        this.emit(trustCardFrame(pending));
      },
      onFailure: () => {
        this.emit({
          type: "error",
          message: "Failed to connect to daemon; see desktop log.",
        });
        this.close();
      },
    });
  }

  private async resolveTrust(choice: TrustChoice): Promise<void> {
    const pending = this.trustPending;
    if (!pending) return;
    this.trustPending = null;
    await resolveTrustFlow(pending, choice, {
      emit: (frame) => this.emit(frame),
      close: () => this.close(),
      createGrantTransport: this.options.createGrantTransport,
    });
  }

  private routeFrame(frame: WireFrame, isMain: boolean): void {
    if (this.mainRequests.handleResponse(frame)) return;
    if (!isMain) return;
    // Daemon→client requests are dropped, mirroring the web gateway's
    // IpcSession reader.
    if (frame.id !== undefined && frame.id !== null) return;
    const translated = translateNotification(frame);
    if (!translated) return;
    if (translated.kind === "stream") this.routeStream(translated.params);
    else if (translated.kind === "clientId")
      this.ownClientId = translated.clientId;
    else this.emit(translated.frame);
  }

  private routeStream(params: unknown): void {
    const disposition = streamDisposition(
      params,
      this.ownClientId,
      this.initialized,
      this.inFlightTurns,
    );
    if (disposition.permission) {
      this.permissions.track(
        disposition.permission.toolUseId,
        disposition.permission.toolName,
      );
    }
    if (disposition.forward) this.emit({ type: "stream", data: params });
  }

  private emit(frame: WireFrame): void {
    for (const listener of [...this.frameListeners]) listener(frame);
  }

  private setState(state: TransportState): void {
    if (this.currentState === state) return;
    this.currentState = state;
    for (const listener of [...this.stateListeners]) listener(state);
  }
}
