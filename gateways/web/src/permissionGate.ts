/**
 * Gateway-side validation of browser permission decisions (#468 finding 5).
 *
 * The permission action used to forward the browser's tool_use_id, decision
 * AND rule verbatim to the daemon — a browser (or anything that XSSed the
 * page) could forge a durable blanket allow rule for the pending tool
 * without a human click, because a tool-name rule matches any input. Now:
 *
 *  - the browser supplies only { tool_use_id, decision };
 *  - `allow_always` is honored only for a tool_use_id the daemon actually
 *    asked about (tracked from the daemon's own `permission_request` stream
 *    event), and the durable rule is derived from that request's recorded
 *    tool name — never from browser input;
 *  - wildcard / rule-syntax characters in the recorded tool name refuse the
 *    durable grant (fail closed).
 */

const PERMISSION_DECISIONS: ReadonlySet<string> = new Set([
  "allow",
  "allow_always",
  "deny",
]);

export function isPermissionDecision(v: unknown): v is string {
  return typeof v === "string" && PERMISSION_DECISIONS.has(v);
}

/**
 * The durable rule for an `allow_always`: a strict tool-name match derived
 * from the daemon's pending request. Tool names are plain identifiers —
 * anything carrying rule syntax (wildcards, parentheses, whitespace) or an
 * implausible length is refused rather than persisted.
 */
export function derivePermissionRule(toolName: unknown): string | null {
  if (typeof toolName !== "string") return null;
  const t = toolName.trim();
  if (!t || t.length > 64 || !/^[A-Za-z0-9_]+$/.test(t)) return null;
  return t;
}

export interface PendingPermission {
  toolName: string;
}

/**
 * Per-connection tracker of the daemon's outstanding permission requests.
 * Fed exclusively from `permission_request` stream events; capped FIFO so a
 * daemon burst cannot grow it without bound. One entry per connection —
 * the map dies with the socket.
 */
export class PendingPermissionTracker {
  private pending = new Map<string, PendingPermission>();
  private readonly cap: number;

  constructor(cap = 256) {
    this.cap = cap;
  }

  record(toolUseId: unknown, toolName: unknown): void {
    if (typeof toolUseId !== "string" || toolUseId.length === 0) return;
    if (typeof toolName !== "string" || toolName.length === 0) return;
    if (!this.pending.has(toolUseId) && this.pending.size >= this.cap) {
      const oldest = this.pending.keys().next().value;
      if (oldest !== undefined) this.pending.delete(oldest);
    }
    this.pending.set(toolUseId, { toolName });
  }

  /** Take (consume) the pending request for a tool_use_id, if any. */
  take(toolUseId: string): PendingPermission | null {
    const p = this.pending.get(toolUseId) ?? null;
    this.pending.delete(toolUseId);
    return p;
  }

  get size(): number {
    return this.pending.size;
  }
}
