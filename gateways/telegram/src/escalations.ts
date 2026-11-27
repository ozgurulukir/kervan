/** Mailbox escalation push (#159): tails the `mailbox.escalation` feed under the state root. */
import * as fs from "fs";
import * as path from "path";

export const FEED_FILE_NAME = "live.jsonl";

/** Coalesce an append burst (write + flush + rotation) into one read. */
export const ESCALATION_POLL_DEBOUNCE_MS = 150;

/** Re-arm the directory watch when the events dir is missing (fresh home). */
export const ESCALATION_WATCH_RETRY_MS = 10_000;

const DEFAULT_DEDUPE_CAPACITY = 512;
const PAST_END = Number.MAX_SAFE_INTEGER; // read past end -> current size

/**
 * One `mailbox.escalation` row: `correlation_id` (the lost message_id), `reason`
 * (`expired` | `stale` | `inbox_overflow` | `outbound_evicted`), `node`, `type`.
 * Optional throughout — parse defensively.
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

/** Push target: explicit `telegram.escalationChatId` wins, else the first allowed chat. */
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
 * `reset` drops decoder state: a rotation landing mid-UTF-8-sequence would
 * otherwise corrupt the new generation's first characters.
 */
export interface FeedTailReader {
  readNew(
    path: string,
    offset: number,
  ): Promise<{ text: string; size: number; bytesRead?: number } | null>;
  reset?(): void;
}

export function makeFeedTailReader(): FeedTailReader {
  let decoder = new TextDecoder("utf-8");
  return {
    reset: () => {
      decoder = new TextDecoder("utf-8");
    },
    readNew: async (path, offset) => {
      let fh: fs.promises.FileHandle;
      try {
        fh = await fs.promises.open(path, "r");
      } catch {
        return null; // feed not created yet
      }
      try {
        const stat = await fh.stat();
        if (stat.size <= offset) {
          return { text: "", size: stat.size, bytesRead: 0 };
        }
        const len = stat.size - offset;
        const buf = Buffer.alloc(len);
        const { bytesRead } = await fh.read(buf, 0, len, offset);
        return {
          text: decoder.decode(buf.subarray(0, bytesRead), { stream: true }),
          size: stat.size,
          bytesRead,
        };
      } finally {
        await fh.close().catch(() => {});
      }
    },
  };
}

export interface EscalationPumpDeps {
  feedPath: string;
  reader: FeedTailReader;
  push: (message: string) => Promise<unknown>;
  onError?: (err: unknown) => void;
  dedupeCapacity?: number;
}

/**
 * Incremental escalation pump: byte-offset tail + line reassembly + bounded
 * dedupe + push. `poll` is idempotent and never throws. On rotation (size drops
 * below the tracked offset — live.jsonl becomes live.1.jsonl) the offset resets
 * and the partial-line buffer is dropped with the dead generation.
 */
export function createEscalationPump(deps: EscalationPumpDeps) {
  const capacity = deps.dedupeCapacity ?? DEFAULT_DEDUPE_CAPACITY;
  const seen = new Set<string>();
  let offset = 0;
  let rest = "";
  let seekPromise: Promise<void> | null = null;
  // Caller-supplied handler, isolated (#181): a throwing onError inside a catch
  // must not poison the seek promise or kill the pump — it is a logging sink.
  const safeOnError = (err: unknown) => {
    try {
      deps.onError?.(err);
    } catch {
      /* handler failure is not the pump's failure */
    }
  };

  async function ingestText(chunk: string): Promise<number> {
    const { lines, rest: tail } = parseFeedChunk(rest, chunk);
    rest = tail;
    let pushed = 0;
    for (const line of lines) {
      let row: unknown;
      try {
        row = JSON.parse(line);
      } catch {
        continue;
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
        // Plain text by design: node/type/correlation_id are feed-borne
        // (remote-peer-influenced) — escape before ever adding a parse_mode.
        await deps.push(formatEscalation(row));
        pushed += 1;
      } catch (err) {
        safeOnError(err);
      }
    }
    return pushed;
  }

  return {
    seenCount(): number {
      return seen.size;
    },
    // Skip history (start at end): polls wait out this memoized seek instead
    // of replaying the feed from offset 0 on a startup race.
    seekToEnd(): Promise<void> {
      seekPromise ??= (async () => {
        try {
          const tail = await deps.reader.readNew(deps.feedPath, PAST_END);
          if (tail !== null) {
            offset = tail.size;
            rest = "";
          }
        } catch (err) {
          safeOnError(err);
        }
      })();
      return seekPromise;
    },
    ingestText,
    /** Read whatever was appended since the last poll and push escalations. */
    async poll(): Promise<number> {
      if (seekPromise) await seekPromise;
      const read = async () => {
        try {
          return await deps.reader.readNew(deps.feedPath, offset);
        } catch (err) {
          safeOnError(err);
          return null;
        }
      };
      let appended = await read();
      if (appended === null) {
        // Feed absent: the next appearance is a fresh generation (first
        // creation, or the recreate after a delete) — drop stale byte
        // state now, or a recreated feed at size ≥ the stale offset would
        // resume mid-file and hide its first escalations (issue #181).
        // A later re-read replays deduped history, never a double push.
        offset = 0;
        rest = "";
        deps.reader.reset?.();
        return 0;
      }
      if (appended.size < offset) {
        // Rotated/truncated: fresh generation starts at 0 — re-read from it.
        rest = "";
        offset = 0;
        deps.reader.reset?.(); // rotation may land mid-UTF-8-sequence
        appended = await read();
        if (appended === null) return 0;
      }
      offset += appended.bytesRead ?? Buffer.byteLength(appended.text, "utf8");
      return ingestText(appended.text);
    },
  };
}

export type EscalationPushHandle = { stop(): void };

/** Wire the pump to the daemon's events dir; every failure degrades to a log. */
export function startEscalationPush(deps: {
  kervanHome: string | null;
  chatId: number;
  sendMessage: (chatId: number, text: string) => Promise<unknown>;
  log?: (line: string) => void;
  debounceMs?: number;
  retryMs?: number;
}): EscalationPushHandle {
  const log = deps.log ?? (() => {});
  // A `null` root (#669) means no feed: stay off rather than tail `./events`.
  if (!deps.kervanHome) {
    log("escalation push disabled: no state root (KERVAN_HOME / HOME)");
    return { stop() {} };
  }
  const debounceMs = deps.debounceMs ?? ESCALATION_POLL_DEBOUNCE_MS;
  const retryMs = deps.retryMs ?? ESCALATION_WATCH_RETRY_MS;
  const feedPath = path.join(deps.kervanHome, "events", FEED_FILE_NAME);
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
