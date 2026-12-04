/**
 * Which local paths the live data channel may read (#467, #535, #669).
 *
 * Split out of `dataChannel.ts` so the channel keeps the protocol (open, parse,
 * watch) while the policy — the artifact allowlist, root containment and the
 * symlink refusal — lives in one readable place. Both are enforced on every read
 * AND on every watch re-read, so the policy has to be a single function.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import * as homePaths from "kervan-ipc/config";

/**
 * The readable artifacts, as root-relative POSIX paths under the data root
 * (KERVAN_HOME). Exactly what the web UI binds today:
 *  — events/live.jsonl   — the fleet event feed (activity feed + telemetry
 *                          panels, both tail-poll it)
 *  — events/live.1.jsonl — its one-deep rotated sibling (rotation merge)
 * Deliberately NOT servable: config.json (web [REDACTED] + provider
 * credentials), memory.jsonl, sessions/ trajectory logs, service logs,
 * mailbox stores, mesh identity/peer state, skills, workspace — every other
 * file under the root is refused.
 */
export const DATA_ALLOWED_FILES: ReadonlySet<string> = new Set([
  "events/live.jsonl",
  "events/live.1.jsonl",
]);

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
export function safeDataPath(
  root: string,
  p: unknown,
  userHome: () => string | null = homePaths.kervanUserHomeOpt,
): string | null {
  if (typeof p !== "string" || p.length === 0) return null;
  const expanded = homePaths.expandTilde(p, userHome());
  if (expanded === null) return null; // `~` and no resolvable home (#669)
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
