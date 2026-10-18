/**
 * Mailbox oversight API (issue #136) — client-side layer over the daemon's
 * read-only mailbox RPC methods.
 *
 * Design rules:
 * - Strict method whitelist: only the four read-only mailbox.* methods may
 *   pass through to the daemon. Anything else is rejected before it reaches
 *   the IPC bridge — this module has no mutation path by construction.
 * - Param sanitization: params are rebuilt key-by-key; unknown keys are
 *   dropped and required string params are enforced.
 * - Defensive normalization: responses from the daemon are untrusted.
 *   Malformed entries are skipped with a warning, never thrown, so the UI
 *   renders everything that IS valid. Missing peer matches degrade to
 *   peer:"unknown_peer" with null alias/tier, mirroring the Rust side.
 */

export const MAILBOX_RPC_METHODS = [
  "mailbox.list",
  "mailbox.detail",
  "mailbox.thread",
  "mailbox.health",
] as const;

export type MailboxRpcMethod = (typeof MAILBOX_RPC_METHODS)[number];

export type MailboxAttestation =
  "verified" | "self" | "invalid" | "missing" | "unknown_peer";

export type MailboxFolder = "inbox" | "outbox" | "queued" | "expired";

export const MAILBOX_FOLDERS: readonly MailboxFolder[] = [
  "inbox",
  "outbox",
  "queued",
  "expired",
];

export interface MailboxProvenance {
  peer: string;
  alias: string | null;
  tier: string | null;
  attestation: MailboxAttestation;
}

export interface MailboxMessage {
  messageId: string | null;
  from: string | null;
  to: string | null;
  type: string | null;
  payload: unknown;
  correlationId: string | null;
  replyTo: string | null;
  createdAt: number | null;
  expiresAt: number | null;
  refArtifactUrn: string | null;
  refArtifactHash: string | null;
  senderTier: string | null;
  provenance: MailboxProvenance;
  queuedPeer: string | null;
  /** Unmodified daemon entry, for the reading pane's full envelope view. */
  raw: Record<string, unknown>;
}

export interface MailboxListResult {
  folders: Record<MailboxFolder, MailboxMessage[]>;
  generatedAt: number | null;
}

export interface MailboxDetailResult {
  message: MailboxMessage | null;
}

export interface MailboxThreadResult {
  correlationId: string | null;
  messages: MailboxMessage[];
}

export interface MailboxPeerHealth {
  peer: string;
  alias: string | null;
  tier: string | null;
  inboxDepth: number;
  inboxCapacity: number;
  outboundDepth: number;
  drops: number;
}

export interface MailboxJournalStats {
  outboundDropped: number;
  inboxDropped: number;
  deliveredTotal: number;
  duplicatesSuppressed: number;
  expiredDropped: number;
  staleDropped: number;
  rejectedTotal: number;
  ackedTotal: number;
  wakesFired: number;
  outboundPending: number;
  peersWithPending: number;
  inboxDepth: number;
}

export interface MailboxHealthResult {
  peers: MailboxPeerHealth[];
  journalStats: MailboxJournalStats;
}

// ── whitelist ──────────────────────────────────────────────────────────────

export function isMailboxMethod(method: unknown): method is MailboxRpcMethod {
  return (
    typeof method === "string" &&
    (MAILBOX_RPC_METHODS as readonly string[]).includes(method)
  );
}

export interface SanitizeOk {
  ok: true;
  params?: Record<string, unknown>;
}
export interface SanitizeErr {
  ok: false;
  error: string;
}

/**
 * Rebuilds params key-by-key from an untrusted payload. Param-less methods
 * return ok with no params; detail/thread require a non-empty string id.
 * Unknown keys on the incoming object are silently dropped.
 */
export function sanitizeMailboxParams(
  method: MailboxRpcMethod,
  raw?: unknown,
): SanitizeOk | SanitizeErr {
  if (method === "mailbox.list" || method === "mailbox.health")
    return { ok: true };
  const requiredId =
    method === "mailbox.detail" ? "message_id" : "correlation_id";
  if (
    raw === undefined ||
    raw === null ||
    typeof raw !== "object" ||
    Array.isArray(raw)
  ) {
    return {
      ok: false,
      error: `${method} requires a '${requiredId}' string param`,
    };
  }
  const value = (raw as Record<string, unknown>)[requiredId];
  if (typeof value !== "string" || value.trim().length === 0) {
    return {
      ok: false,
      error: `${method} requires a non-empty string '${requiredId}'`,
    };
  }
  return { ok: true, params: { [requiredId]: value.trim() } };
}

// ── defensive field helpers ────────────────────────────────────────────────

function stringOrNull(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function numberOrNull(
  value: unknown,
  warnings: string[],
  field: string,
): number | null {
  if (value === undefined || value === null) return null;
  if (typeof value === "number" && Number.isFinite(value)) return value;
  warnings.push(`mailbox: non-numeric ${field} skipped`);
  return null;
}

function numberOr(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// "self" is emitted by the Rust daemon (shared_client/mesh.rs) for
// self-addressed loopback mail whose signature verifies against the node's
// own key — it must pass through uncoerced, not fall into the "invalid"
// fallback below.
const ATTESTATION_VALUES: readonly MailboxAttestation[] = [
  "verified",
  "self",
  "invalid",
  "missing",
  "unknown_peer",
];

function normalizeProvenance(
  raw: unknown,
  warnings: string[],
): MailboxProvenance {
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: message without provenance object");
    return {
      peer: "unknown_peer",
      alias: null,
      tier: null,
      attestation: "unknown_peer",
    };
  }
  const attestationRaw = raw.attestation;
  const attestation: MailboxAttestation =
    typeof attestationRaw === "string" &&
    (ATTESTATION_VALUES as readonly string[]).includes(attestationRaw)
      ? (attestationRaw as MailboxAttestation)
      : (warnings.push("mailbox: unknown attestation status"), "invalid");
  const peer = stringOrNull(raw.peer);
  return {
    peer: peer !== null && peer.length > 0 ? peer : "unknown_peer",
    alias: stringOrNull(raw.alias),
    tier: stringOrNull(raw.tier),
    attestation,
  };
}

/**
 * Normalizes one daemon message entry. Returns null (with a warning) for
 * malformed entries — never throws.
 */
export function normalizeMailboxMessage(
  raw: unknown,
  warnings: string[],
): MailboxMessage | null {
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: skipped a malformed message entry");
    return null;
  }
  const messageId = stringOrNull(raw.message_id);
  if (messageId === null) {
    warnings.push("mailbox: message entry without message_id");
  }
  return {
    messageId,
    from: stringOrNull(raw.from),
    to: stringOrNull(raw.to),
    type: stringOrNull(raw.type),
    payload: raw.payload ?? null,
    correlationId: stringOrNull(raw.correlation_id),
    replyTo: stringOrNull(raw.reply_to),
    createdAt: numberOrNull(raw.created_at, warnings, "created_at"),
    expiresAt: numberOrNull(raw.expires_at, warnings, "expires_at"),
    refArtifactUrn: stringOrNull(raw.ref_artifact_urn),
    refArtifactHash: stringOrNull(raw.ref_artifact_hash),
    senderTier: stringOrNull(raw.sender_tier),
    provenance: normalizeProvenance(raw.provenance, warnings),
    queuedPeer: stringOrNull(raw.queued_peer),
    raw,
  };
}

function normalizeMessageArray(
  raw: unknown,
  warnings: string[],
): MailboxMessage[] {
  if (!Array.isArray(raw)) {
    warnings.push("mailbox: folder payload was not an array");
    return [];
  }
  const out: MailboxMessage[] = [];
  for (const entry of raw) {
    const message = normalizeMailboxMessage(entry, warnings);
    if (message !== null) out.push(message);
  }
  return out;
}

// ── response normalizers ───────────────────────────────────────────────────

export function normalizeMailboxList(
  raw: unknown,
  warnings: string[],
): MailboxListResult {
  const folders: Record<MailboxFolder, MailboxMessage[]> = {
    inbox: [],
    outbox: [],
    queued: [],
    expired: [],
  };
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: list response was not an object");
    return { folders, generatedAt: null };
  }
  const rawFolders = raw.folders;
  if (isPlainObject(rawFolders)) {
    for (const folder of MAILBOX_FOLDERS) {
      folders[folder] = normalizeMessageArray(rawFolders[folder], warnings);
    }
  } else {
    warnings.push("mailbox: list response missing folders object");
  }
  return {
    folders,
    generatedAt: numberOrNull(raw.generated_at, warnings, "generated_at"),
  };
}

export function normalizeMailboxDetail(
  raw: unknown,
  warnings: string[],
): MailboxDetailResult {
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: detail response was not an object");
    return { message: null };
  }
  // A null/absent message is a legitimate miss, not malformed input.
  if (raw.message === null || raw.message === undefined)
    return { message: null };
  return { message: normalizeMailboxMessage(raw.message, warnings) };
}

export function normalizeMailboxThread(
  raw: unknown,
  warnings: string[],
): MailboxThreadResult {
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: thread response was not an object");
    return { correlationId: null, messages: [] };
  }
  return {
    correlationId: stringOrNull(raw.correlation_id),
    messages: normalizeMessageArray(raw.messages, warnings),
  };
}

const JOURNAL_STATS_KEYS = [
  "outbound_dropped",
  "inbox_dropped",
  "delivered_total",
  "duplicates_suppressed",
  "expired_dropped",
  "stale_dropped",
  "rejected_total",
  "acked_total",
  "wakes_fired",
  "outbound_pending",
  "peers_with_pending",
  "inbox_depth",
] as const;
type DaemonJournalStatKey = (typeof JOURNAL_STATS_KEYS)[number];

export function normalizeMailboxHealth(
  raw: unknown,
  warnings: string[],
): MailboxHealthResult {
  const emptyStats: MailboxJournalStats = {
    outboundDropped: 0,
    inboxDropped: 0,
    deliveredTotal: 0,
    duplicatesSuppressed: 0,
    expiredDropped: 0,
    staleDropped: 0,
    rejectedTotal: 0,
    ackedTotal: 0,
    wakesFired: 0,
    outboundPending: 0,
    peersWithPending: 0,
    inboxDepth: 0,
  };
  if (!isPlainObject(raw)) {
    warnings.push("mailbox: health response was not an object");
    return { peers: [], journalStats: emptyStats };
  }
  const peers: MailboxPeerHealth[] = [];
  if (Array.isArray(raw.peers)) {
    for (const entry of raw.peers) {
      if (!isPlainObject(entry)) {
        warnings.push("mailbox: skipped a malformed peer health entry");
        continue;
      }
      peers.push({
        peer: stringOrNull(entry.peer) ?? "unknown_peer",
        alias: stringOrNull(entry.alias),
        tier: stringOrNull(entry.tier),
        inboxDepth: numberOr(entry.inbox_depth, 0),
        inboxCapacity: numberOr(entry.inbox_capacity, 0),
        outboundDepth: numberOr(entry.outbound_depth, 0),
        drops: numberOr(entry.drops, 0),
      });
    }
  } else {
    warnings.push("mailbox: health response missing peers array");
  }
  const stats = isPlainObject(raw.journal_stats) ? raw.journal_stats : null;
  if (stats === null)
    warnings.push("mailbox: health response missing journal_stats");
  const journalStats = { ...emptyStats };
  for (const key of JOURNAL_STATS_KEYS) {
    const camel = key.replace(/_([a-z])/g, (_, c: string) =>
      c.toUpperCase(),
    ) as keyof MailboxJournalStats;
    journalStats[camel] = numberOr(stats === null ? undefined : stats[key], 0);
  }
  return { peers, journalStats };
}

/**
 * Dispatches normalization by RPC method. Unknown methods return null.
 * Wired into the WS bridge: every daemon response forwarded to the browser
 * passes through here first.
 */
export function normalizeMailboxResult(
  method: MailboxRpcMethod,
  raw: unknown,
  warnings: string[],
):
  | MailboxListResult
  | MailboxDetailResult
  | MailboxThreadResult
  | MailboxHealthResult
  | null {
  switch (method) {
    case "mailbox.list":
      return normalizeMailboxList(raw, warnings);
    case "mailbox.detail":
      return normalizeMailboxDetail(raw, warnings);
    case "mailbox.thread":
      return normalizeMailboxThread(raw, warnings);
    case "mailbox.health":
      return normalizeMailboxHealth(raw, warnings);
  }
}
