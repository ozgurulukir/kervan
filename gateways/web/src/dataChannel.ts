/**
 * SmartUI live data channel — read/watch whitelisted local files so bound
 * panels can re-render on change. Pure gateway feature: the daemon is not
 * involved. Spec-declared paths must resolve inside the KERVAN_HOME root,
 * both lexically and (once the file exists) physically. The whitelist is
 * root-scoped, so the fleet event feed (events/live.jsonl and its rotated
 * sibling events/live.1.jsonl) is already in scope; the optional tail
 * param serves the last N JSONL rows without shipping the whole file.
 */
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { kervanHome } from "kervan-ipc/config";

/** Updates are pushed over the WS in one message — refuse to buffer more. */
export const MAX_DATA_FILE_BYTES = 2 * 1024 * 1024;

/** Coalesce the event burst a single rewrite produces into one re-read. */
export const DATA_UPDATE_DEBOUNCE_MS = 150;

/** One-shot compensating re-read after a rotation rename gap (ENOENT). */
export const ROTATION_RETRY_MS = DATA_UPDATE_DEBOUNCE_MS * 2;

export type DataMsg = {
  id?: unknown;
  op?: unknown;
  path?: unknown;
  /** Optional tail: return only the last N JSONL rows (clamped 1..1000). */
  tail?: unknown;
};

/** Just the send surface the channel needs — a WebSocket satisfies it. */
export interface DataSocket {
  send(data: string): unknown;
}

interface WatchEntry {
  watcher: fs.FSWatcher;
  timer: NodeJS.Timeout | null;
  /** One-shot compensating re-read after a rotation rename gap. */
  retry: NodeJS.Timeout | null;
  /** Tail clamp to re-apply on every debounced update for this bind. */
  tail: number | null;
}

const watchers = new WeakMap<object, Map<string, WatchEntry>>();

export function resolveDataRoot(): string {
  // Shared helper (#181): the trimmed KERVAN_HOME resolution the CLI and
  // ts-ipc use, so a whitespace-padded env value cannot fork a second
  // data root away from where the daemon writes the feed.
  return path.resolve(kervanHome());
}

/**
 * Resolve a spec-declared path to the absolute path to read, or null when it
 * leaves the root. The lexical check runs first; for files already on disk
 * the physical path must stay inside the root too, so a symlink planted
 * under the root cannot point the read elsewhere. Returns the lexical path
 * (not the realpath) so the watch tracks the name the daemon rewrites.
 */
export function safeDataPath(root: string, p: unknown): string | null {
  if (typeof p !== "string" || p.length === 0) return null;
  const expanded = p.startsWith("~") ? path.join(os.homedir(), p.slice(1)) : p;
  const resolved = path.resolve(expanded);
  const base = path.resolve(root);
  if (resolved !== base && !resolved.startsWith(base + path.sep)) return null;
  let real: string;
  try {
    real = fs.realpathSync(resolved);
  } catch {
    // A dangling symlink (target missing) also makes realpath throw — fail
    // closed there instead of trusting the lexical check, or a planted
    // symlink could escape the root. Only a genuinely absent path may fall
    // back to the lexical result ("not on disk yet").
    try {
      if (fs.lstatSync(resolved).isSymbolicLink()) return null;
    } catch {
      /* absent — the lexical check is all we have */
    }
    return resolved;
  }
  return real === base || real.startsWith(base + path.sep) ? resolved : null;
}

/** Clamp the optional tail param to a sane N (1..1000); null when absent. */
export function parseTail(v: unknown): number | null {
  if (typeof v !== "number" || !Number.isFinite(v)) return null;
  return Math.max(1, Math.min(1000, Math.floor(v)));
}

/** Parse a whitelisted file into the JSON/JSONL/raw value pushed to clients. */
export async function parseDataFile(
  p: string,
  tail?: number | null,
): Promise<unknown> {
  const stat = await fsp.stat(p);
  if (stat.size > MAX_DATA_FILE_BYTES) {
    throw new Error(`file larger than the ${MAX_DATA_FILE_BYTES} byte cap`);
  }
  const raw = await fsp.readFile(p, "utf8");
  if (p.endsWith(".jsonl")) {
    const rows = raw
      .split("\n")
      .filter((l) => l.trim().length > 0)
      .map((l) => {
        try {
          return JSON.parse(l);
        } catch {
          return { line: l };
        }
      });
    return tail ? rows.slice(-tail) : rows;
  }
  if (p.endsWith(".json")) return JSON.parse(raw);
  return raw;
}

export async function handleDataAction(
  root: string,
  ws: DataSocket,
  msg: DataMsg,
): Promise<void> {
  const id = typeof msg.id === "string" ? msg.id : "";
  if (!id) return;
  const reply = (payload: Record<string, unknown>) => {
    try {
      ws.send(JSON.stringify({ type: "data", id, ...payload }));
    } catch {
      /* socket closed */
    }
  };
  const resolved = safeDataPath(root, msg.path);
  if (!resolved) {
    reply({ op: "error", message: "Path outside allowed root (~/.kervan)" });
    return;
  }
  if (msg.op === "unwatch") {
    closeWatcher(watchers.get(ws)?.get(resolved));
    watchers.get(ws)?.delete(resolved);
    return;
  }
  const tail = parseTail(msg.tail);
  let body: unknown;
  try {
    body = await parseDataFile(resolved, tail);
  } catch (err) {
    reply({
      op: "error",
      message: err instanceof Error ? err.message : String(err),
    });
    return;
  }
  reply({ op: "snapshot", path: resolved, body });
  let map = watchers.get(ws);
  if (!map) {
    map = new Map();
    watchers.set(ws, map);
  }
  if (map.has(resolved)) return; // already watched
  watchDataFile(map, ws, resolved, id, tail);
}

/** Drop every watcher for a socket — called when the WebSocket closes. */
export function closeDataWatchers(ws: DataSocket): void {
  const map = watchers.get(ws);
  if (!map) return;
  for (const entry of map.values()) closeWatcher(entry);
  watchers.delete(ws);
}

function closeWatcher(entry: WatchEntry | undefined): void {
  if (!entry) return;
  if (entry.timer) clearTimeout(entry.timer);
  if (entry.retry) clearTimeout(entry.retry);
  try {
    entry.watcher.close();
  } catch {
    /* already closed */
  }
}

/**
 * Watch the parent directory rather than the file itself: the daemon
 * replaces state files via write-temp + rename, which swaps the inode, so a
 * file watch would go silently dead on the first rewrite. Directory events
 * name the changed entry — filter to the bound basename, then re-read.
 * This also makes rotation-aware watching fall out for free: a rotating
 * feed (events/live.jsonl -> live.1.jsonl + recreate) fires a dir event for
 * the recreated basename, so no re-pointing is needed. Some platforms
 * coalesce rename+create into one event while the file is briefly absent;
 * a one-shot ENOENT retry (below) covers that gap. One bind per path —
 * the first requested tail wins.
 */
function watchDataFile(
  map: Map<string, WatchEntry>,
  ws: DataSocket,
  resolved: string,
  id: string,
  tail: number | null,
): void {
  let watcher: fs.FSWatcher;
  try {
    watcher = fs.watch(path.dirname(resolved), (_event, filename) => {
      if (filename && filename !== path.basename(resolved)) return;
      if (entry.timer) clearTimeout(entry.timer);
      entry.timer = setTimeout(() => {
        entry.timer = null;
        void pushUpdate();
      }, DATA_UPDATE_DEBOUNCE_MS);
    });
  } catch {
    return; // watch unsupported — snapshot-only mode
  }
  const entry: WatchEntry = { watcher, timer: null, retry: null, tail };
  const pushUpdate = (): void => {
    parseDataFile(resolved, entry.tail)
      .then((body) => {
        try {
          ws.send(
            JSON.stringify({
              type: "data",
              id,
              op: "update",
              path: resolved,
              body,
            }),
          );
        } catch {
          /* socket closed */
        }
      })
      .catch((err: unknown) => {
        /* mid-write or removed — the next dir event compensates. During
           rotation the bound file can be gone between rename and recreate
           and platforms may coalesce the events: schedule exactly one
           compensating re-read when we saw ENOENT. */
        if (
          (err as NodeJS.ErrnoException | null)?.code === "ENOENT" &&
          !entry.retry
        ) {
          entry.retry = setTimeout(() => {
            entry.retry = null;
            void pushUpdate();
          }, ROTATION_RETRY_MS);
        }
      });
  };
  watcher.on("error", () => {
    // e.g. inotify limits or the directory vanished: drop the watch; the
    // client's next data request re-registers it.
    closeWatcher(entry);
    map.delete(resolved);
  });
  map.set(resolved, entry);
}
