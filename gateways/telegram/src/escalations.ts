/**
 * Mailbox escalation push (issue #159): the daemon writes envelope-loss
 * escalations (`mailbox.escalation`) to the fleet event feed at
 * `<BAOCLAW_HOME>/events/live.jsonl`, never over the IPC socket. This module
 * tails that feed (like the web gateway's data channel) and pushes each
 * escalation to the operator chat; send failures are logged, never fatal.
 */
import * as fs from "fs";
import * as path from "path";

/** Feed file name inside the daemon's events directory (daemon contract). */
export const FEED_FILE_NAME = "live.jsonl";

/** Coalesce an append burst (write + flush + rotation) into one read. */
export const ESCALATION_POLL_DEBOUNCE_MS = 150;

/** Re-arm the directory watch when the events dir is missing (fresh home). */
export const ESCALATION_WATCH_RETRY_MS = 10_000;

const DEFAULT_DEDUPE_CAPACITY = 512;

/**
 * One `mailbox.escalation` feed row: `correlation_id` is the lost envelope's
 * message_id, `reason` is `expired` | `stale` | `inbox_overflow` |
 * `outbound_evicted`, `node` the sending node id, `type` the message type.
 * Fields are optional from the consumer's side — parse defensively.
 */
export interface MailboxEscalationRecord {
  ts?: string;
  kind?: string;
  node?: string;
  reason?: string;
  correlation_id?: string;
  type?: string;
}

/** Type guard for a feed row: only `kind === "mailbox.escalation"` qualifies. */
export function isMailboxEscalation(v: unknown): v is MailboxEscalationRecord {
  return (
    typeof v === "object" &&
    v !== null &&
    (v as { kind?: unknown }).kind === "mailbox.escalation"
  );
}

/** Compact operator-facing notice: what was lost, why, where from. */
export function formatEscalation(record: MailboxEscalationRecord): string {
  const reason =
    typeof record.reason === "string" && record.reason !== ""
      ? record.reason
      : "unknown";
  const lines = [`⚠️ Envelope lost (${reason})`];
  if (typeof record.node === "string" && record.node !== "") {
    lines.push(`Node: ${record.node}`);
  }
  if (typeof record.correlation_id === "string" && record.correlation_id) {
    lines.push(`Message: ${record.correlation_id}`);
  }
  if (typeof record.type === "string" && record.type !== "") {
    lines.push(`Type: ${record.type}`);
  }
  return lines.join("\n");
}

/**
 * Resolve the push target: explicit `telegram.escalationChatId` wins, else
 * the first allowlisted chat (startup refuses an empty allowlist, so a live
 * gateway always has a fallback target).
 */
export function resolveEscalationChat(cfg: {
  escalationChatId: number | null;
  allowedChatIds: number[];
}): number | null {
  if (
    typeof cfg.escalationChatId === "number" &&
    Number.isSafeInteger(cfg.escalationChatId)
  ) {
    return cfg.escalationChatId;
  }
  return cfg.allowedChatIds.length > 0 ? cfg.allowedChatIds[0] : null;
}

/** Split appended text into complete JSONL lines plus the partial tail. */
export function parseFeedChunk(
  buffered: string,
  chunk: string,
): { lines: string[]; rest: string } {
  const combined = buffered + chunk;
  const parts = combined.split("\n");
  const rest = parts.pop() ?? "";
  return { lines: parts.filter((l) => l.trim().length > 0), rest };
}

/**
 * File-tail seam: `readNew` returns the bytes appended since `offset`
 * (stream-decoded, so multi-byte characters split across polls never corrupt
 * a line) plus the file size (rotation detector); null = no file yet.
 * Reading past the end is legal and yields the current size — the seek seam.
 */
export interface FeedTailReader {
  readNew(
    path: string,
    offset: number,
  ): Promise<{ text: string; size: number } | null>;
}

export function makeFeedTailReader(): FeedTailReader {
  const decoder = new TextDecoder("utf-8");
  return {
    readNew: async (path, offset) => {
      let fh: fs.promises.FileHandle;
      try {
        fh = await fs.promises.open(path, "r");
      } catch {
        return null; // feed not created yet
      }
      try {
        const stat = await fh.stat();
        if (stat.size <= offset) return { text: "", size: stat.size };
        const len = stat.size - offset;
        const buf = Buffer.alloc(len);
        await fh.read(buf, 0, len, offset);
        return { text: decoder.decode(buf, { stream: true }), size: stat.size };
      } finally {
        await fh.close().catch(() => {});
      }
    },
  };
}

export interface EscalationPumpDeps {
  feedPath: string;
  reader: FeedTailReader;
  /** Deliver one formatted notice. Throw = delivery failure (logged). */
  push: (message: string) => Promise<unknown>;
  onError?: (err: unknown) => void;
  dedupeCapacity?: number;
}

/**
 * Incremental escalation pump: byte-offset tail + line reassembly + bounded
 * dedupe + push. `poll` is idempotent and failure-isolated; the pump never
 * throws. On rotation (size shrinks below the tracked offset — the daemon
 * renames live.jsonl to live.1.jsonl and recreates it) the offset resets and
 * the partial-line buffer is dropped with the dead generation.
 */
export function createEscalationPump(deps: EscalationPumpDeps) {
  const capacity = deps.dedupeCapacity ?? DEFAULT_DEDUPE_CAPACITY;
  const seen = new Set<string>();
  let offset = 0;
  let rest = "";

  /** Feed appended text through; returns how many notices were pushed. */
  async function ingestText(chunk: string): Promise<number> {
    const { lines, rest: tail } = parseFeedChunk(rest, chunk);
    rest = tail;
    let pushed = 0;
    for (const line of lines) {
      let row: unknown;
      try {
        row = JSON.parse(line);
      } catch {
        continue; // not JSON — not ours
      }
      if (!isMailboxEscalation(row)) continue;
      // Redelivery key: message id + reason (a new reason = a new loss).
      const key = `${row.correlation_id ?? ""}|${row.reason ?? ""}`;
      if (seen.has(key)) continue;
      seen.add(key);
      if (seen.size > capacity) {
        const oldest = seen.values().next().value;
        if (oldest !== undefined) seen.delete(oldest);
      }
      try {
        await deps.push(formatEscalation(row));
        pushed += 1;
      } catch (err) {
        // Delivery failure must never crash the gateway: log and continue.
        deps.onError?.(err);
      }
    }
    return pushed;
  }

  return {
    seenCount(): number {
      return seen.size;
    },
    /** Skip history: start at the current end (no replay on gateway restart). */
    async seekToEnd(): Promise<void> {
      try {
        const tail = await deps.reader.readNew(
          deps.feedPath,
          Number.MAX_SAFE_INTEGER,
        );
        if (tail !== null) {
          offset = tail.size;
          rest = "";
        }
      } catch (err) {
        deps.onError?.(err);
      }
    },
    /** Raw-text ingest: poll's building block and the direct test seam. */
    ingestText,
    /** Read whatever was appended since the last poll and push escalations. */
    async poll(): Promise<number> {
      const read = async () => {
        try {
          return await deps.reader.readNew(deps.feedPath, offset);
        } catch (err) {
          deps.onError?.(err);
          return null;
        }
      };
      let appended = await read();
      if (appended === null) return 0;
      if (appended.size < offset) {
        // Rotated or truncated: the fresh generation starts at zero — the
        // first read was sliced with the stale offset, so re-read from 0.
        rest = "";
        offset = 0;
        appended = await read();
        if (appended === null) return 0;
      }
      offset += Buffer.byteLength(appended.text, "utf8");
      return ingestText(appended.text);
    },
  };
}

export type EscalationPushHandle = { stop(): void };

/** Wire the pump to the daemon's events dir; every failure degrades to a log. */
export function startEscalationPush(deps: {
  baoclawHome: string;
  chatId: number;
  sendMessage: (chatId: number, text: string) => Promise<unknown>;
  log?: (line: string) => void;
  debounceMs?: number;
  retryMs?: number;
}): EscalationPushHandle {
  const log = deps.log ?? (() => {});
  const debounceMs = deps.debounceMs ?? ESCALATION_POLL_DEBOUNCE_MS;
  const retryMs = deps.retryMs ?? ESCALATION_WATCH_RETRY_MS;
  const feedPath = path.join(deps.baoclawHome, "events", FEED_FILE_NAME);
  const pump = createEscalationPump({
    feedPath,
    reader: makeFeedTailReader(),
    push: (message) => deps.sendMessage(deps.chatId, message),
    onError: (err) => log(`escalation push error: ${err}`),
  });

  let watcher: fs.FSWatcher | null = null;
  let debounce: NodeJS.Timeout | null = null;
  let retry: NodeJS.Timeout | null = null;
  let stopped = false;

  const schedulePoll = () => {
    if (debounce) return;
    debounce = setTimeout(() => {
      debounce = null;
      pump.poll().catch((err) => log(`escalation feed poll failed: ${err}`));
    }, debounceMs);
  };
  const closeWatch = () => {
    watcher?.close();
    watcher = null;
  };
  const armRetry = () => {
    if (stopped || retry) return;
    retry = setTimeout(() => {
      retry = null;
      armWatch();
    }, retryMs);
  };
  const armWatch = () => {
    if (stopped) return;
    try {
      watcher = fs.watch(path.dirname(feedPath), schedulePoll);
      watcher.on("error", () => {
        closeWatch();
        armRetry();
      });
    } catch {
      armRetry();
    }
  };

  void pump.seekToEnd();
  armWatch();
  return {
    stop() {
      stopped = true;
      closeWatch();
      clearTimeout(debounce ?? undefined);
      clearTimeout(retry ?? undefined);
    },
  };
}
