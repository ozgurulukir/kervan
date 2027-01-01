/**
 * Unified Permission Bridge for multi-channel gateways.
 *
 * Implements the standard 3-keyword (allow / always / deny) state machine,
 * auto-expiry windows, supersede handling, and late-reply grace period.
 */

import type { ChannelFormatter } from "./formatters/index.js";
import { plainFormatter } from "./formatters/plain.js";
import { createLogger } from "../logger.js";
import type { PermissionResponseParams } from "../protocol/payloads.js";
import type { IpcMethodMap } from "../protocol/methods.js";

const logger = createLogger("permission-bridge");

/** Stringify an unknown thrown value for logging. */
function describeError(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export type PermissionDecision = "allow" | "allow_always" | "deny";

export interface PendingPermissionRequest {
  tool_use_id: string;
  tool_name: string;
  input_preview?: string;
  target_path?: string;
  message_id?: number;
}

/**
 * Keyed-narrow receiver (#1005): the bridge only ever sends
 * `permissionResponse`, so params/results check against `IpcMethodMap`
 * instead of riding a string-typed escape hatch. Both `IpcClient`
 * (keyed overload) and `ControlChannel` (keyed overload) satisfy it.
 */
export interface PermissionRpcTarget {
  request(
    method: "permissionResponse",
    params: PermissionResponseParams,
  ): Promise<IpcMethodMap["permissionResponse"]["result"]>;
}

export const PERMISSION_TIMEOUT_MS = 300_000; // 300 seconds
export const LATE_REPLY_GRACE_MS = 60_000; // 60 seconds
export const LATE_PERMISSION_ACK =
  "⏳ That permission request was already resolved — it timed out or was handled elsewhere. Nothing to approve.";

/**
 * Parse a plain-text reply as a permission decision.
 * Returns null when the text is not a decision keyword.
 */
export function parsePermissionReply(text: string): PermissionDecision | null {
  const normalized = text.trim().toLowerCase();
  switch (normalized) {
    case "y":
    case "yes":
    case "allow":
      return "allow";
    case "a":
    case "always":
      return "allow_always";
    case "n":
    case "no":
    case "deny":
      return "deny";
    default:
      return null;
  }
}

/**
 * Build a human-readable permission prompt formatted for the channel.
 */
export function formatPermissionRequest(
  toolName: string,
  inputPreview: string,
  timeoutSecs: number,
  targetPath?: string,
  formatter: ChannelFormatter = plainFormatter,
): string {
  const preview = inputPreview || "—";
  const title = formatter.bold("🔐 Permission Request");
  const toolLine = `${formatter.bold("Tool:")} ${toolName}`;
  const lines = [title, toolLine];
  if (targetPath) {
    lines.push(
      `${formatter.bold("Target:")} ${targetPath} (outside project dirs)`,
    );
  }
  lines.push(
    `${formatter.bold("Input:")} ${preview}`,
    "",
    `Reply ${formatter.code("yes")} to allow / ${formatter.code("always")} to always allow this tool / ${formatter.code("no")} to deny (auto-denied after ${timeoutSecs}s)`,
  );
  return lines.join("\n");
}

export type PermissionExpireCallback<TKey = string> = (
  key: TKey,
  toolUseId: string,
  reason: "timeout" | "superseded",
) => void;

/**
 * Core PermissionManager state machine parameterized by channel key (e.g. chatId or phone).
 */
export class BasePermissionManager<
  TKey = string,
  TReq extends PendingPermissionRequest = PendingPermissionRequest,
> {
  protected pending = new Map<TKey, TReq>();
  protected timers = new Map<TKey, ReturnType<typeof setTimeout>>();
  protected lastResolved = new Map<TKey, number>();

  /**
   * Drop `lastResolved` entries older than the late-reply grace window. A
   * long-running gateway sees unbounded distinct chat/phone keys, so without
   * a periodic prune the map grows for the life of the process. Called from
   * the register/resolve paths so pruning rides normal traffic and needs no
   * timer of its own. (Entries at or inside the window are kept: a decision
   * keyword arriving within the grace is still recognised as a late reply.)
   */
  protected pruneLastResolved(now: number = Date.now()): void {
    for (const [key, at] of this.lastResolved) {
      if (now - at >= LATE_REPLY_GRACE_MS) this.lastResolved.delete(key);
    }
  }

  /**
   * Register a new pending permission request for a channel key.
   * If a previous request was pending, it is superseded and its timer cancelled.
   */
  registerPending(
    key: TKey,
    request: TReq,
    onExpire: PermissionExpireCallback<TKey>,
    timeoutMs: number = PERMISSION_TIMEOUT_MS,
  ): void {
    this.pruneLastResolved();
    const existing = this.pending.get(key);
    const oldTimer = this.timers.get(key);
    if (oldTimer) {
      clearTimeout(oldTimer);
      this.timers.delete(key);
    }

    if (existing) {
      this.lastResolved.set(key, Date.now());
      try {
        onExpire(key, existing.tool_use_id, "superseded");
      } catch (err) {
        logger.error(
          `[permission] error invoking supersede onExpire: ${describeError(err)}`,
        );
      }
    }

    this.pending.set(key, request);

    const ms = timeoutMs > 0 ? timeoutMs : PERMISSION_TIMEOUT_MS;

    const timer = setTimeout(() => {
      this.timers.delete(key);
      const current = this.pending.get(key);
      if (current && current.tool_use_id === request.tool_use_id) {
        this.pending.delete(key);
        this.lastResolved.set(key, Date.now());
        try {
          onExpire(key, current.tool_use_id, "timeout");
        } catch (err) {
          logger.error(
            `[permission] error invoking timeout onExpire: ${describeError(err)}`,
          );
        }
      }
    }, ms);
    timer.unref();

    this.timers.set(key, timer);
  }

  /**
   * Handle an inbound text reply.
   */
  async handleResponse(
    key: TKey,
    text: string,
    target: PermissionRpcTarget,
  ): Promise<
    { decision: PermissionDecision; delivered: boolean } | "late" | null
  > {
    const decision = parsePermissionReply(text);
    if (!decision) return null;

    const current = this.pending.get(key);
    if (!current) {
      if (this.isRecentlyResolved(key)) {
        return "late";
      }
      return null;
    }

    return this.resolvePending(key, decision, target);
  }

  /**
   * Whether the key's last permission request left the pending state within
   * `graceMs` — a decision keyword arriving now is a late reply to that
   * request, not a normal chat message. (Telegram, feishu and whatsapp each
   * carried an identical copy of this predicate; it lives on the base now.)
   */
  isRecentlyResolved(
    key: TKey,
    graceMs: number = LATE_REPLY_GRACE_MS,
  ): boolean {
    const at = this.lastResolved.get(key);
    return at !== undefined && Date.now() - at < graceMs;
  }

  /**
   * Explicitly resolve a pending request with a given decision.
   */
  async resolvePending(
    key: TKey,
    decision: PermissionDecision,
    target: PermissionRpcTarget,
    ruleOverride?: string,
  ): Promise<{ decision: PermissionDecision; delivered: boolean } | null> {
    this.pruneLastResolved();
    const current = this.pending.get(key);
    if (!current) return null;

    const timer = this.timers.get(key);
    if (timer) {
      clearTimeout(timer);
      this.timers.delete(key);
    }
    this.pending.delete(key);
    this.lastResolved.set(key, Date.now());

    const rule =
      decision === "allow_always"
        ? (ruleOverride ?? current.tool_name)
        : undefined;

    let delivered = false;
    try {
      const res = await target.request("permissionResponse", {
        tool_use_id: current.tool_use_id,
        decision,
        ...(rule !== undefined ? { rule } : {}),
      });
      delivered = res?.delivered === true;
    } catch (err) {
      logger.error(
        `[permission] failed to deliver permissionResponse: ${describeError(err)}`,
      );
      delivered = false;
    }

    return { decision, delivered };
  }

  getPending(key: TKey): TReq | null {
    return this.pending.get(key) ?? null;
  }

  clearPending(key: TKey): void {
    const timer = this.timers.get(key);
    if (timer) {
      clearTimeout(timer);
      this.timers.delete(key);
    }
    this.pending.delete(key);
  }

  cleanup(): void {
    for (const timer of this.timers.values()) {
      clearTimeout(timer);
    }
    this.timers.clear();
    this.pending.clear();
    this.lastResolved.clear();
  }
}
