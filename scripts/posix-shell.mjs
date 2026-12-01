// Host POSIX-shell probe shared by the `*.sh` gates and their self-tests.
//
// Everything Kervan ships as a shell script (`install.sh`, `install-binary.sh`,
// `release-sync-version.sh`, …) needs a POSIX shell to run, and those scripts
// are the product on Linux/macOS. On Windows native there is no `bash` on PATH
// unless the user installed Git Bash or WSL, so the `sh`-driven parts of
// `npm run verify-all` cannot run there. They used to fail with a raw
// `spawnSync` ENOENT (`status: null`) that read like a broken test rather than
// an absent prerequisite (#826).
//
// Policy: a missing shell is a *skip with a reason*, never a silent pass and
// never a failure. CI always has a shell and stays the authority — `--require`
// (see `run-sh.mjs`) turns a missing shell into a hard error there.

import { spawnSync } from "node:child_process";

/** Reason reported by every skipped `*.sh` gate; also asserted by the tests. */
export const NO_SHELL =
  "no POSIX shell (bash/sh) on PATH — the *.sh gates run in CI";

const DEFAULT_CANDIDATES = ["bash", "sh"];
const probes = new Map();

/**
 * Name of a shell that exists on this host, or `null`.
 *
 * Cached per candidate list: `bash` first (the scripts are
 * `#!/usr/bin/env bash` and use `[[ ]]`), then plain `sh` so a minimal image
 * still runs them where they are portable. The cache key is the list itself,
 * so a test can probe an absent name without disturbing the real answer.
 */
export function posixShell(candidates = DEFAULT_CANDIDATES) {
  const key = candidates.join(",");
  if (probes.has(key)) return probes.get(key);
  let found = null;
  for (const candidate of candidates) {
    const probe = spawnSync(candidate, ["-c", "exit 0"], { stdio: "ignore" });
    if (!probe.error && probe.status === 0) {
      found = candidate;
      break;
    }
  }
  probes.set(key, found);
  return found;
}

/**
 * Wraps `test`/`describe` (or any node:test registrar) so its cases report a
 * skip with `NO_SHELL` instead of running when the host has no shell.
 *
 * The options form is preserved: `test(name, options, fn)` and
 * `test(name, fn)` both work, and an existing `skip`/`todo` is kept.
 */
export function skipWithoutShell(register, shell = posixShell()) {
  return (name, ...rest) => {
    if (shell) return register(name, ...rest);
    const [first, second] = rest;
    if (first && typeof first === "object") {
      return register(name, { ...first, skip: NO_SHELL }, second);
    }
    return register(name, { skip: NO_SHELL }, first);
  };
}
