/**
 * Stream-event disposition and permission tracking for the desktop
 * gateway transport (#1240) — the TS mirror of the web gateway's
 * `route_notification` filtering: only this connection's own
 * `stream/event` frames forward, terminal events with no turn in flight
 * on this connection are dropped, and `permission_request` tool names
 * are remembered (bounded FIFO) for `allow_always` rule derivation.
 */
import type { WireFrame } from "./types";

const TEAM_EVENT_METHODS = new Set([
  "team/started",
  "team/wave_started",
  "team/agent_progress",
  "team/agent_completed",
  "team/wave_paused",
  "team/wave_completed",
  "team/artifact_saved",
  "team/artifact_conflict",
  "team/error",
  "team/completed",
]);

export type NotificationTranslation =
  | { kind: "frame"; frame: WireFrame }
  | { kind: "clientId"; clientId: number }
  | { kind: "stream"; params: unknown }
  | null;

/** Translate one daemon notification to its browser-frame shape. */
export function translateNotification(
  frame: WireFrame,
): NotificationTranslation {
  const method = typeof frame.method === "string" ? frame.method : frame.type;
  const params = frame.params !== undefined ? frame.params : frame.data;
  if (method === "stream/event") return { kind: "stream", params };
  if (method === "client_id_changed") {
    const clientId =
      params && typeof params === "object" && !Array.isArray(params)
        ? (params as Record<string, unknown>).client_id
        : undefined;
    return typeof clientId === "number" ? { kind: "clientId", clientId } : null;
  }
  if (method === "catalog/event") {
    return { kind: "frame", frame: { type: "catalogEvent", data: params } };
  }
  if (TEAM_EVENT_METHODS.has(method)) {
    return {
      kind: "frame",
      frame: { type: "teamEvent", method, data: params },
    };
  }
  return null;
}

export function isTerminalStreamType(type: unknown): boolean {
  return type === "result" || type === "error";
}

export interface StreamDisposition {
  forward: boolean;
  permission?: { toolUseId: string; toolName: string };
}

export function streamDisposition(
  params: unknown,
  ownClientId: number | null,
  initialized: boolean,
  inFlightTurns: number,
): StreamDisposition {
  if (!initialized || ownClientId === null) return { forward: false };
  if (!params || typeof params !== "object" || Array.isArray(params)) {
    return { forward: false };
  }
  const data = params as Record<string, unknown>;
  if (data.client_id !== ownClientId) return { forward: false };
  const permission =
    data.type === "permission_request"
      ? {
          toolUseId:
            typeof data.tool_use_id === "string" ? data.tool_use_id : "",
          toolName: typeof data.tool_name === "string" ? data.tool_name : "",
        }
      : undefined;
  if (isTerminalStreamType(data.type) && inFlightTurns === 0) {
    return { forward: false, permission };
  }
  return { forward: true, permission };
}

/** Bounded FIFO of outstanding permission asks, keyed by tool_use_id. */
export class PermissionTracker {
  private readonly pending = new Map<string, string>();

  constructor(private readonly cap: number) {}

  track(toolUseId: string, toolName: string): void {
    if (!toolUseId) return;
    if (!this.pending.has(toolUseId)) {
      while (this.pending.size >= this.cap) {
        const oldest = this.pending.keys().next().value;
        if (oldest === undefined) break;
        this.pending.delete(oldest);
      }
    }
    this.pending.set(toolUseId, toolName);
  }

  take(toolUseId: string): string | undefined {
    const toolName = this.pending.get(toolUseId);
    this.pending.delete(toolUseId);
    return toolName;
  }
}
