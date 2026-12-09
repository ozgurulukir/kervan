/**
 * Workspace-root containment for the web gateway.
 *
 * The browser supplies `?cwd=` on the WebSocket handshake. Without a
 * server-side boundary a token holder could point the agent at $HOME or
 * ~/.ssh, and the trust card would then offer to enroll that path globally.
 * Roots are canonicalized (symlinks resolved) and compared by path segments —
 * a bare string prefix would accept `/work-evil` under root `/work`.
 *
 * Containment alone is not enough when a launcher defaults the roots to $HOME:
 * ~/.ssh, ~/.aws and ~/.kervan are *inside* that root (#941). Private
 * directories are therefore refused by policy, whatever the roots say.
 */
import * as fs from "fs";
import * as path from "path";
import { kervanHomeOpt } from "kervan-ipc/config";

/** Env knob holding comma-separated absolute workspace roots. */
export const ALLOWED_ROOTS_ENV = "KERVAN_WEB_ALLOWED_ROOTS";

/** Env knob set by installed launchers when KERVAN_WEB_ALLOWED_ROOTS and config are unset. */
export const DEFAULT_ROOTS_ENV = "KERVAN_WEB_DEFAULT_ROOTS";

/** Parse `--allowed-roots <csv>` (or `--allowed-roots=<csv>`) from CLI args. */
export function parseAllowedRootsFlag(
  args: readonly string[],
): string | undefined {
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--allowed-roots") {
      const next = args[i + 1];
      return next !== undefined && !next.startsWith("--") ? next : undefined;
    }
    if (args[i]?.startsWith("--allowed-roots=")) {
      return args[i].slice("--allowed-roots=".length);
    }
  }
  return undefined;
}

export interface ResolveAllowedRootsInput {
  cliRoots?: string | undefined;
  envRaw?: string | undefined;
  configRoots?: readonly string[] | undefined;
  launcherDefaultRaw?: string | undefined;
  fallbackCwd: string;
  warn?: (message: string) => void;
}

function canonicalizeEntries(
  entries: readonly string[],
  warn: (message: string) => void,
): string[] {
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

function splitCsv(raw: string): string[] {
  return raw
    .split(",")
    .map((entry) => entry.trim())
    .filter(Boolean);
}

/**
 * Resolve allowed roots in precedence order:
 * `--allowed-roots` CLI flag > `KERVAN_WEB_ALLOWED_ROOTS` env > `web.allowed_roots` config
 * > `KERVAN_WEB_DEFAULT_ROOTS` (launcher default) > `[fallbackCwd]`.
 */
export function resolveAllowedRoots(input: ResolveAllowedRootsInput): string[] {
  const warn = input.warn ?? (() => {});
  const rawCandidate =
    input.cliRoots !== undefined && input.cliRoots.trim() !== ""
      ? splitCsv(input.cliRoots)
      : input.envRaw !== undefined && input.envRaw.trim() !== ""
        ? splitCsv(input.envRaw)
        : input.configRoots && input.configRoots.length > 0
          ? input.configRoots.map((r) => r.trim()).filter(Boolean)
          : input.launcherDefaultRaw !== undefined &&
              input.launcherDefaultRaw.trim() !== ""
            ? splitCsv(input.launcherDefaultRaw)
            : [input.fallbackCwd];
  return canonicalizeEntries(rawCandidate, warn);
}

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

export function resolveGatewayRoots(
  args: readonly string[],
  configRoots: readonly string[] | undefined,
  fallbackCwd: string,
  warn: (message: string) => void = () => {},
): string[] {
  return resolveAllowedRoots({
    cliRoots: parseAllowedRootsFlag(args),
    envRaw: process.env[ALLOWED_ROOTS_ENV],
    configRoots,
    launcherDefaultRaw: process.env[DEFAULT_ROOTS_ENV],
    fallbackCwd,
    warn,
  });
}

/**
 * The `{type:"error"}` frame message for a workspace refused as outside the
 * roots (#952). It names the EFFECTIVE roots this process resolved at startup,
 * so an operator whose `projects new --trust` just reported success can see
 * exactly which list the gateway enforces — a half-upgraded gateway still
 * enforcing yesterday's roots is the #952 scenario, and "which roots?" is the
 * question the bare refusal left unanswered. The roots are the operator's own
 * configured admission boundary, not client-supplied data (a refused `?cwd=`
 * is still never echoed back, #941).
 */
export function outsideRootsFrameMessage(
  allowedRoots: readonly string[],
): string {
  const list = allowedRoots.join(", ") || "(none set)";
  return `Workspace path is not in the gateway's allowed roots (allowed: ${list}). Set KERVAN_WEB_ALLOWED_ROOTS or web.allowed_roots on the host, then retry.`;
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
  return resolveAllowedRoots({ envRaw: raw, fallbackCwd, warn });
}

/**
 * The Kervan state root, canonical when it exists. `kervanHomeOpt()` is the
 * single source of truth (`KERVAN_HOME`, else `~/.kervan`), so a relocated
 * state root without a dot in its name is protected too (#669, #941).
 */
export function kervanStateRootOpt(): string | null {
  const raw = kervanHomeOpt();
  if (!raw) return null;
  const resolved = path.resolve(raw);
  return canonicalizePath(resolved) ?? resolved;
}

/**
 * A directory the gateway must never enroll as a workspace, even when it sits
 * inside an allowed root (#941): any dot-prefixed path segment (the convention
 * for credentials and tool state) or the Kervan state root itself (config,
 * identity keys, memory, transcripts). Symlinks are already resolved by the
 * caller, so a link named like a project cannot hide a private target.
 */
export function isSensitiveWorkspace(
  canonicalCandidate: string,
  stateRoot: string | null = kervanStateRootOpt(),
): boolean {
  const base = path.parse(canonicalCandidate).root;
  const segments = path.relative(base, canonicalCandidate).split(path.sep);
  if (segments.some((segment) => segment.startsWith("."))) return true;
  return stateRoot !== null && isWithinRoot(canonicalCandidate, stateRoot);
}

/** True when a canonical candidate is admissible: private-free and rooted. */
export function isAllowedWorkspace(
  canonicalCandidate: string,
  allowedRoots: readonly string[],
  stateRoot: string | null = kervanStateRootOpt(),
): boolean {
  if (isSensitiveWorkspace(canonicalCandidate, stateRoot)) return false;
  return allowedRoots.some((root) => isWithinRoot(canonicalCandidate, root));
}
