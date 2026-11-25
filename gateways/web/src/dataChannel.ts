/**
 * SmartUI live data channel — read/watch an explicit allowlist of local
 * state files so bound panels can re-render on change. Pure gateway
 * feature: the daemon is not involved.
 *
 * #467: the channel used to serve ANY file under the KERVAN_HOME root
 * (root containment + symlink checks only), which exposed the config file
 * (bearer token + provider credentials), trajectory/session logs, service
 * logs, mailbox stores and mesh identity material to any token holder.
 * It now serves exactly the enumerated UI artifacts below and refuses
 * everything else — deny by default. To expose another artifact, add its
 * exact root-relative path to DATA_ALLOWED_FILES (never a directory or a
 * pattern) with a test.
 */
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import * as path from "node:path";
import { kervanHomeOpt, kervanUserHomeOpt } from "kervan-ipc/config";
import { ConnectionWatches } from "./dataWatch.js";

/** Updates are pushed over the WS in one message — refuse to buffer more. */
export const MAX_DATA_FILE_BYTES = 2 * 1024 * 1024;

/**
 * The readable artifacts, as root-relative POSIX paths under the data root
 * (KERVAN_HOME). Exactly what the web UI binds today:
 *  - events/live.jsonl   — the fleet event feed (activity feed + telemetry
 *                          panels, both tail-poll it)
 *  - events/live.1.jsonl — its one-deep rotated sibling (rotation merge)
 * Deliberately NOT servable: config.json (web bearer token + provider
 * credentials), memory.jsonl, sessions/ trajectory logs, service logs,
 * mailbox stores, mesh identity/peer state, skills, workspace — every other
 * file under the root is refused.
 */
export const DATA_ALLOWED_FILES: ReadonlySet<string> = new Set([
  "events/live.jsonl",
  "events/live.1.jsonl",
]);

/**
 * Bound files one connection may watch — explicit backstop for the day the
 * allowlist grows (#467: watches used to be unbounded). Requests beyond the
 * cap are refused with a clear error; the client can unwatch to make room.
 */
export const MAX_DATA_WATCHES_PER_CONNECTION = 64;

export type DataMsg = {
  id?: unknown;
  op?: unknown;
  path?: unknown;
  /** Optional tail: return only the last N JSONL rows (clamped 1..1000). */
  tail?: unknown;
};

/** Test seams for handleDataAction — production uses the constants. */
export interface DataActionOpts {
  /** Override the readable-artifact allowlist. */
  allowedFiles?: ReadonlySet<string>;
  /** Override the per-connection watch cap. */
  maxWatches?: number;
}

/** Just the send surface the channel needs — a WebSocket satisfies it. */
export interface DataSocket {
  send(data: string): unknown;
}

const watches = new WeakMap<object, ConnectionWatches>();

/**
 * Resolve the containment root for the live data channel, or `null` when no
 * state root resolves (#669).
 *
 * `null` is load-bearing: `path.resolve("")` is the process cwd, so an empty
 * root would make the channel's allowlist *relative to wherever the gateway was
 * launched* — the exact fallback the daemon-side resolver deleted. The caller
 * must refuse the request instead.
 */
export function resolveDataRoot(): string | null {
  // Shared helper (#181): the trimmed KERVAN_HOME resolution the CLI and
  // ts-ipc use, so a whitespace-padded env value cannot fork a second
  // data root away from where the daemon writes the feed.
  const home = kervanHomeOpt();
  return home ? path.resolve(home) : null;
}

/**
 * Whether a resolved path is one of the enumerated readable artifacts.
 * Compares the root-relative path in POSIX form so the allowlist is
 * separator-independent; `false` for the root itself and for anything
 * outside it.
 */
export function isDataPathAllowed(
  root: string,
  resolved: string,
  allowed: ReadonlySet<string> = DATA_ALLOWED_FILES,
): boolean {
  const rel = path.relative(path.resolve(root), path.resolve(resolved));
  if (!rel || rel.startsWith("..") || path.isAbsolute(rel)) return false;
  return allowed.has(rel.split(path.sep).join("/"));
}

/**
 * Resolve a spec-declared path to the absolute path to read, or null when it
 * leaves the root. The lexical check runs first; for files already on disk
 * the physical path must stay inside the root too, so a symlink planted
 * under the root cannot point the read elsewhere. Returns the lexical path
 * (not the realpath) so the watch tracks the name the daemon rewrites.
 * Root containment only — the artifact allowlist is applied on top.
 */
export function safeDataPath(root: string, p: unknown): string | null {
  if (typeof p !== "string" || p.length === 0) return null;
  // `~` is the operator's real home (`user_home_opt()`), never the state root;
  // with no home resolvable there is nothing to expand to and containment refuses.
  const home = p.startsWith("~") ? kervanUserHomeOpt() : null;
  const expanded = home ? path.join(home, p.slice(1)) : p;
  const resolved = path.resolve(expanded);
  const base = path.resolve(root);
  if (resolved !== base && !resolved.startsWith(base + path.sep)) return null;

  // Refuse symlinks under base (#535)
  let cur = base;
  const parts = path.relative(base, resolved).split(path.sep);
  for (const part of parts) {
    if (!part || part === ".") continue;
    cur = path.join(cur, part);
    try {
      if (fs.lstatSync(cur).isSymbolicLink()) return null;
    } catch {
      break;
    }
  }

  let real: string;
  try {
    real = fs.realpathSync(resolved);
  } catch {
    // A dangling symlink (target missing) also makes realpath throw — fail
    // closed there instead of trusting the lexical check. Only a genuinely
    // absent path may fall back to the lexical result ("not on disk yet").
    try {
      if (fs.lstatSync(resolved).isSymbolicLink()) return null;
    } catch {
      /* absent — the lexical check is all we have */
    }
    return resolved;
  }
  let realBase = base;
  try {
    realBase = fs.realpathSync(base);
  } catch {}
  return real === realBase || real.startsWith(realBase + path.sep)
    ? resolved
    : null;
}

/** Clamp the optional tail param to a sane N (1..1000); null when absent. */
export function parseTail(v: unknown): number | null {
  if (typeof v !== "number" || !Number.isFinite(v)) return null;
  return Math.max(1, Math.min(1000, Math.floor(v)));
}

/** Parse an allowlisted file into the JSON/JSONL/raw value pushed to clients. */
export async function parseDataFile(
  p: string,
  tail?: number | null,
): Promise<unknown> {
  const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0);
  const handle = await fsp.open(p, flags);
  let raw: string;
  try {
    const stat = await handle.stat();
    if (stat.size > MAX_DATA_FILE_BYTES) {
      throw new Error(`file larger than the ${MAX_DATA_FILE_BYTES} byte cap`);
    }
    raw = await handle.readFile("utf8");
  } finally {
    await handle.close();
  }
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
  root: string | null,
  ws: DataSocket,
  msg: DataMsg,
  opts: DataActionOpts = {},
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
  // `null` is the no-state-root sentinel from `resolveDataRoot` (#669). An empty
  // root would resolve every candidate path against the gateway's cwd, so the
  // channel refuses instead of serving files it cannot contain.
  if (!root) {
    reply({
      op: "error",
      message:
        "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the live data channel is disabled",
    });
    return;
  }
  const resolved = safeDataPath(root, msg.path);
  if (!resolved) {
    reply({
      op: "error",
      // Deliberately root-relative: a bearer-token holder has no business
      // learning the operator's absolute state-root path (#669). The absolute
      // form stays in the server log via `root`.
      message: "Path outside the data root",
    });
    return;
  }
  if (!isDataPathAllowed(root, resolved, opts.allowedFiles)) {
    reply({ op: "error", message: "File is not on the data allowlist" });
    return;
  }
  const registry = watches.get(ws) ?? new ConnectionWatches();
  watches.set(ws, registry);
  if (msg.op === "unwatch") {
    registry.unbind(resolved);
    return;
  }
  const cap = opts.maxWatches ?? MAX_DATA_WATCHES_PER_CONNECTION;
  if (!registry.has(resolved) && registry.size >= cap) {
    reply({
      op: "error",
      message: `Watch cap reached (${cap} files per connection)`,
    });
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
  if (registry.has(resolved)) return; // already watched — first tail wins
  registry.bind(resolved, async () => {
    const rechecked = safeDataPath(root, resolved);
    if (!rechecked || !isDataPathAllowed(root, rechecked, opts.allowedFiles)) {
      registry.unbind(resolved);
      return;
    }
    let update: unknown;
    try {
      update = await parseDataFile(rechecked, tail);
    } catch {
      return;
    }
    try {
      ws.send(
        JSON.stringify({
          type: "data",
          id,
          op: "update",
          path: resolved,
          body: update,
        }),
      );
    } catch {
      /* socket closed */
    }
  });
}

/** Drop every watcher for a socket — called when the WebSocket closes. */
export function closeDataWatchers(ws: DataSocket): void {
  watches.get(ws)?.closeAll();
  watches.delete(ws);
}
