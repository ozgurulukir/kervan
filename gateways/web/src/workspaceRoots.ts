/**
 * Workspace-root containment for the web gateway.
 *
 * The browser supplies `?cwd=` on the WebSocket handshake. Without a
 * server-side boundary a token holder could point the agent at $HOME or
 * ~/.ssh, and the trust card would then offer to enroll that path globally.
 * Roots are canonicalized (symlinks resolved) and compared by path segments —
 * a bare string prefix would accept `/work-evil` under root `/work`.
 */
import * as fs from "fs";
import * as path from "path";

/** Env knob holding comma-separated absolute workspace roots. */
export const ALLOWED_ROOTS_ENV = "KERVAN_WEB_ALLOWED_ROOTS";

/** Resolve symlinks; null means the path does not exist — callers fail closed. */
export function canonicalizePath(candidate: string): string | null {
  try {
    return fs.realpathSync(candidate);
  } catch {
    return null;
  }
}

/** True when `candidate` is `root` itself or lives beneath it. */
export function isWithinRoot(candidate: string, root: string): boolean {
  const rel = path.relative(root, candidate);
  return (
    rel === "" ||
    (rel !== ".." && !rel.startsWith(".." + path.sep) && !path.isAbsolute(rel))
  );
}

/**
 * Parse the configured roots, falling back to the gateway's own cwd. Entries
 * that are not absolute or cannot be canonicalized are dropped: a path that
 * does not exist today must not become an allowed root if created later.
 */
export function loadAllowedRoots(
  raw: string | undefined,
  fallbackCwd: string,
  warn: (message: string) => void = () => {},
): string[] {
  const entries =
    raw === undefined || raw.trim() === ""
      ? [fallbackCwd]
      : raw
          .split(",")
          .map((entry) => entry.trim())
          .filter(Boolean);
  const roots: string[] = [];
  for (const entry of entries) {
    if (!path.isAbsolute(entry)) {
      warn(`ignoring non-absolute allowed root: ${entry}`);
      continue;
    }
    const canonical = canonicalizePath(entry);
    if (canonical === null) {
      warn(`ignoring non-existent allowed root: ${entry}`);
      continue;
    }
    if (!roots.includes(canonical)) roots.push(canonical);
  }
  return roots;
}

/** True when a canonical candidate is inside at least one allowed root. */
export function isAllowedWorkspace(
  canonicalCandidate: string,
  allowedRoots: readonly string[],
): boolean {
  return allowedRoots.some((root) => isWithinRoot(canonicalCandidate, root));
}
