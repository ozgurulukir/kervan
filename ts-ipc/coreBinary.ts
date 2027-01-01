/**
 * Hardened resolution of the `kervan-core` daemon binary (issue #462).
 *
 * The CLI used to search `<cwd>/kervan-core/target/release` and
 * `<cwd>/target/release` before the installed locations. Because `target/` is
 * git-ignored, an untrusted checkout could plant a binary there and get it
 * executed with the operator's privileges simply by running `kervan` in that
 * directory. Those working-directory candidates are now removed from the
 * default search order entirely; they are reachable only behind the explicit
 * `KERVAN_DEV_WORKSPACE_BIN` opt-in.
 *
 * Every candidate that actually exists is validated before it is returned:
 * it must be a regular file, owned by the current uid, and not writable by
 * group or others. A candidate that exists but fails validation is refused
 * (fail closed) rather than silently skipped. `verifyCoreBinary` is exported
 * so callers can re-check immediately before spawning (TOCTOU narrowing).
 *
 * All inputs (env, cwd, home, uid, stat) are injectable so the ordering and
 * the ownership/mode assertions are unit-testable without touching the real
 * filesystem or the real process identity.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

/** The filesystem facts we assert on a resolved binary. */
export interface BinaryStat {
  isFile(): boolean;
  isSymbolicLink(): boolean;
  uid: number;
  mode: number;
}

/** `null` means "does not exist / could not be stat'ed". */
export type StatFn = (candidate: string) => BinaryStat | null;

export interface CoreBinaryResolution {
  /** Absolute path of the chosen candidate (or the first candidate when none exists). */
  path: string;
  /** Human-readable label of the candidate that produced `path`. */
  source: string;
  /** True when an existing, validated binary was found. */
  found: boolean;
}

export interface ResolveCoreBinaryOptions {
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  homeDir?: string;
  scriptDir?: string;
  uid?: number;
  stat?: StatFn;
  /** Platform seam; the mode assertion is POSIX-only (see `verifyCoreBinary`). */
  platform?: NodeJS.Platform;
}

/** Raised when a candidate exists but fails a safety assertion. */
export class CoreBinaryError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CoreBinaryError";
  }
}

const defaultStat: StatFn = (candidate) => {
  try {
    return fs.lstatSync(candidate) as BinaryStat;
  } catch {
    return null;
  }
};

/**
 * Directory of a module, decoded from its URL (#1524).
 *
 * The URL pathname percent-encodes spaces, `#` and `%`, so an install under
 * such a directory resolved a scriptDir that never exists on disk;
 * `fileURLToPath` decodes (and strips the leading `/` off a Windows drive
 * letter) the way the filesystem expects.
 */
export function scriptDirFromModuleUrl(moduleUrl: string | URL): string {
  return path.dirname(fileURLToPath(moduleUrl));
}

function scriptDirOfThisPackage(): string {
  try {
    return scriptDirFromModuleUrl(import.meta.url);
  } catch {
    return "";
  }
}

/**
 * Assert that `binaryPath` is safe to execute. Throws `CoreBinaryError` with
 * an actionable message otherwise. Call again immediately before spawn.
 */
export function verifyCoreBinary(
  binaryPath: string,
  options: { uid?: number; stat?: StatFn; platform?: NodeJS.Platform } = {},
): void {
  const uid = options.uid ?? process.getuid?.();
  const stat = options.stat ?? defaultStat;
  const platform = options.platform ?? process.platform;
  const st = stat(binaryPath);

  if (!st) {
    throw new CoreBinaryError(
      `Core binary not found at '${binaryPath}'. To fix, run \`cargo build --release\` in kervan-core and install the binary under ~/.kervan/bin.`,
    );
  }
  if (st.isSymbolicLink()) {
    throw new CoreBinaryError(
      `Refusing to run core binary at '${binaryPath}': it is a symbolic link. To fix, install a regular file owned by you (not a symlink).`,
    );
  }
  if (!st.isFile()) {
    throw new CoreBinaryError(
      `Refusing to run core binary at '${binaryPath}': it is not a regular file. To fix, install a regular file at that path.`,
    );
  }
  if (uid !== undefined && st.uid !== uid) {
    throw new CoreBinaryError(
      `Refusing to run core binary at '${binaryPath}': owned by uid ${st.uid}, expected ${uid}. To fix, install a copy owned by your user.`,
    );
  }
  // S_IWGRP (0o020) | S_IWOTH (0o002): group/other-writable is a privilege
  // escalation vector even when the file is owned by us. POSIX-only: win32
  // synthesises 0o666 for every regular file, so this assertion could only
  // ever fail there while NTFS ACLs are what actually gate the file.
  if (platform !== "win32" && st.mode & 0o022) {
    throw new CoreBinaryError(
      `Refusing to run core binary at '${binaryPath}': writable by group or others (mode ${(st.mode & 0o777).toString(8)}). To fix, run \`chmod go-w '${binaryPath}'\`.`,
    );
  }
}

/**
 * Resolve the daemon binary. The first candidate that exists is validated and
 * returned; a candidate that exists but is unsafe is refused (fail closed).
 * When no candidate exists, `found` is false and `path` is the first candidate
 * (so callers can still print an actionable "not found" diagnostic).
 */
export function resolveCoreBinary(
  options: ResolveCoreBinaryOptions = {},
): CoreBinaryResolution {
  const env = options.env ?? process.env;
  const cwd = options.cwd ?? process.cwd();
  const home = options.homeDir ?? os.homedir();
  const scriptDir = options.scriptDir ?? scriptDirOfThisPackage();
  const uid = options.uid ?? process.getuid?.();
  const stat = options.stat ?? defaultStat;
  const platform = options.platform ?? process.platform;

  const candidates: Array<{ path: string; source: string }> = [];

  // Explicit, user-named overrides first (still validated below).
  if (env.KERVAN_CORE_BIN) {
    candidates.push({
      path: path.resolve(cwd, env.KERVAN_CORE_BIN),
      source: "KERVAN_CORE_BIN",
    });
  }

  // Workspace binaries are available ONLY behind an explicit opt-in. The env
  // var may name a specific path; enabling it also restores the two legacy
  // cwd-relative candidates for local development.
  const devOverride = env.KERVAN_DEV_WORKSPACE_BIN;
  if (devOverride) {
    candidates.push({
      path: path.resolve(cwd, devOverride),
      source: "KERVAN_DEV_WORKSPACE_BIN",
    });
    candidates.push({
      path: path.resolve(
        cwd,
        "kervan-core",
        "target",
        "release",
        "kervan-core",
      ),
      source: "dev workspace (cwd/kervan-core/target/release)",
    });
    candidates.push({
      path: path.resolve(cwd, "target", "release", "kervan-core"),
      source: "dev workspace (cwd/target/release)",
    });
  }

  // Installed, user-owned locations (absolute, never cwd-relative).
  candidates.push({
    path: path.resolve(home, ".kervan", "bin", "kervan-core"),
    source: "~/.kervan/bin",
  });
  candidates.push({
    path: path.resolve(home, ".local", "bin", "kervan-core"),
    source: "~/.local/bin",
  });

  // Script-relative locations: tied to the installed package, not the cwd.
  if (scriptDir) {
    candidates.push({
      path: path.resolve(
        scriptDir,
        "..",
        "kervan-core",
        "target",
        "release",
        "kervan-core",
      ),
      source: "package build output",
    });
    candidates.push({
      path: path.resolve(scriptDir, "..", "bin", "kervan-core"),
      source: "package bin",
    });
    candidates.push({
      path: path.resolve(scriptDir, "kervan-core"),
      source: "package sibling",
    });
  }

  let verificationError: Error | null = null;
  for (const candidate of candidates) {
    if (stat(candidate.path)) {
      try {
        verifyCoreBinary(candidate.path, { uid, stat, platform });
        return { path: candidate.path, source: candidate.source, found: true };
      } catch (err) {
        if (!verificationError) {
          verificationError =
            err instanceof Error ? err : new Error(String(err));
        }
      }
    }
  }

  if (verificationError) {
    throw verificationError;
  }

  return {
    path: candidates[0]?.path ?? "kervan-core",
    source: "not found",
    found: false,
  };
}

/**
 * A resolve attempt with its failure kept instead of discarded: a discriminated
 * union, so "resolved with no path" and "failed with a path" are unrepresentable
 * and no caller has to invent a sentinel for either half (#712).
 */
export type CoreBinarySelection =
  | { ok: true; path: string; found: boolean; source: string }
  | { ok: false; error: Error };

/**
 * Resolve the core binary for a command that is about to spawn it, keeping the
 * reason for a failure.
 *
 * `resolveCoreBinary` throws when a candidate exists but is unsafe (symlink,
 * foreign-owned, group-writable). Callers that swallow that error and fall back
 * to the bare name `"kervan-core"` turn a precise, actionable refusal into the
 * misleading "Core binary not found at 'kervan-core'" — pointing the operator
 * at a build step when the real fix is `chmod go-w` (#712). Commands that never
 * spawn the binary (`--help`, connecting to a running daemon) can ignore
 * `error`; report it as a failed check (`doctor`) or refuse (`requireCoreBinary`
 * at every spawn site) rather than substituting a name.
 */
export function selectCoreBinary(
  options: ResolveCoreBinaryOptions = {},
): CoreBinarySelection {
  try {
    return { ok: true, ...resolveCoreBinary(options) };
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err : new Error(String(err)),
    };
  }
}

/**
 * The path for a command that is about to spawn the core binary, or the kept
 * refusal thrown (#712): `main()` renders it as a fatal error, so an unsafe or
 * missing binary is reported as itself rather than as the bare name
 * "kervan-core" that resolution failed to produce.
 */
export function requireCoreBinary(selection: CoreBinarySelection): string {
  if (!selection.ok) throw selection.error;
  return selection.path;
}
