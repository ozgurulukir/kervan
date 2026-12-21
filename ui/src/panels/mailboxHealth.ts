/**
 * Mailbox health + folder-list models (#1239): peer depth/capacity
 * rows, journal counters, and selection retirement (#186). Split
 * from `mailbox.ts` to keep each module inside the 200-line budget.
 */
import { asArray, asRecord, displayOf, numOf, textOf } from "./model";
import { safeAliasText } from "./mailboxText";
import type { MailboxMessage } from "./mailbox";

export interface MailboxPeer {
  peer?: unknown;
  alias?: unknown;
  tier?: unknown;
  inboxCapacity?: unknown;
  inboxDepth?: unknown;
  outboundDepth?: unknown;
  drops?: unknown;
}

export interface MailboxHealth {
  peers?: MailboxPeer[];
  journalStats?: Record<string, unknown> | null;
}

export type MailboxFolders = Record<string, MailboxMessage[]>;

export interface PeerHealthModel {
  name: string;
  tier: string;
  capacity: number;
  depth: number;
  outbound: number;
  drops: number;
  percent: number;
}

export function peerHealthModel(peer: MailboxPeer): PeerHealthModel {
  const capacity = numOf(peer.inboxCapacity);
  const depth = numOf(peer.inboxDepth);
  return {
    name: safeAliasText(
      textOf(peer.alias, textOf(peer.peer, "unknown_peer")),
      textOf(peer.peer, "unknown_peer"),
    ),
    tier: displayOf(peer.tier),
    capacity,
    depth,
    outbound: numOf(peer.outboundDepth),
    drops: numOf(peer.drops),
    percent:
      capacity > 0 ? Math.min(100, Math.round((depth / capacity) * 100)) : 0,
  };
}

export const JOURNAL_STAT_KEYS = [
  "outboundDropped",
  "inboxDropped",
  "deliveredTotal",
  "duplicatesSuppressed",
  "expiredDropped",
  "staleDropped",
  "rejectedTotal",
  "ackedTotal",
  "wakesFired",
  "outboundPending",
  "peersWithPending",
  "inboxDepth",
] as const;

export interface JournalStatModel {
  key: string;
  label: string;
  value: number;
  /** `bad` for drop-class counters > 0, `good` for delivered/acked > 0. */
  tone: "" | "bad" | "good";
}

export function journalStatModels(
  stats: Record<string, unknown> | null | undefined,
): JournalStatModel[] {
  if (!stats) return [];
  return JOURNAL_STAT_KEYS.map((key) => {
    const value = numOf(stats[key]);
    const label = key.replace(/([A-Z])/g, " $1").toLowerCase();
    const tone: JournalStatModel["tone"] =
      /dropped|expired|stale|rejected/.test(label) && value > 0
        ? "bad"
        : /delivered|acked/.test(label) && value > 0
          ? "good"
          : "";
    return { key, label, value, tone };
  });
}

/** Normalize a `mailbox.health` reply (null when malformed). */
export function mailboxHealthOf(data: unknown): MailboxHealth | null {
  const record = asRecord(data);
  if (!record) return null;
  const peers = asArray(record.peers).filter(
    (p): p is MailboxPeer => asRecord(p) !== null,
  );
  return {
    peers,
    journalStats: asRecord(record.journalStats),
  };
}

/** Normalize a `mailbox.list` reply's folders (null when malformed). */
export function mailboxFoldersOf(data: unknown): MailboxFolders | null {
  const record = asRecord(data);
  const folders = record ? asRecord(record.folders) : null;
  if (!folders) return null;
  const out: MailboxFolders = {};
  for (const [key, value] of Object.entries(folders)) {
    out[key] = asArray(value).filter(
      (m): m is MailboxMessage => asRecord(m) !== null,
    );
  }
  return out;
}

/**
 * Selection retirement (#186): if the selected message vanished from
 * every folder (the in-memory journal clears on daemon restart),
 * retire the selection. Only on positive evidence — a malformed
 * reply (`folders === null`) keeps the current selection.
 */
export function shouldRetireSelection(
  folders: MailboxFolders | null,
  selectedId: string | null,
): boolean {
  if (!selectedId || !folders) return false;
  const stillThere = Object.values(folders).some((arr) =>
    arr.some((m) => m.messageId === selectedId),
  );
  return !stillThere;
}

export const SELECTION_RETIRED_TEXT =
  "Selection retired \u2014 the mailbox journal is in-memory and clears on daemon restart.";
