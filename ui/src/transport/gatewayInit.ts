/**
 * `initialize` handshake driver for the desktop gateway transport.
 *
 * Mirrors the web gateway's connection setup: send `initialize` with the
 * connection's cwd/session, probe `session.info` for turn state, then
 * synthesize the browser `init` frame. A structured
 * `workspace_untrusted` refusal is handed back as pending trust instead
 * of a failure so the surface can show the trust card.
 */
import type { TrustPending } from "./gatewayActions";
import { trustPendingFromError } from "./gatewayTrust";
import type { WireFrame } from "./types";

export interface HandshakeDeps {
  requestMain(
    method: string,
    params: unknown,
    timeoutMs?: number,
  ): Promise<unknown>;
  cwd: string;
  sharedSessionId: string;
  frameCwd: string;
  probeTimeoutMs: number;
  isStale(): boolean;
  emit(frame: WireFrame): void;
  onOpen(clientId: number | null): void;
  onTrust(pending: TrustPending): void;
  onFailure(): void;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

export async function performHandshake(deps: HandshakeDeps): Promise<void> {
  let result: unknown;
  try {
    result = await deps.requestMain("initialize", {
      cwd: deps.cwd,
      settings: {},
      protocol_version: "1",
      shared_session_id: deps.sharedSessionId,
    });
  } catch (error) {
    if (deps.isStale()) return;
    const pending = trustPendingFromError(
      error,
      deps.cwd,
      deps.sharedSessionId,
    );
    if (pending) {
      deps.onTrust(pending);
      return;
    }
    deps.onFailure();
    return;
  }
  if (deps.isStale()) return;
  const fields = asRecord(result);
  deps.onOpen(typeof fields.client_id === "number" ? fields.client_id : null);
  let turnActive: boolean | undefined;
  try {
    const info = asRecord(
      await deps.requestMain("session.info", null, deps.probeTimeoutMs),
    );
    if (typeof info.turn_busy === "boolean") turnActive = info.turn_busy;
  } catch {
    // Probe failure leaves turn_active unknown, never read as idle.
  }
  if (deps.isStale()) return;
  const { turn_active: _ta, turn_outcome: _to, ...rest } = fields;
  deps.emit({
    type: "init",
    cwd: deps.frameCwd,
    daemon: { pid: 0 },
    data: {
      ...rest,
      ...(turnActive !== undefined ? { turn_active: turnActive } : {}),
      turn_outcome: null,
    },
  });
}
