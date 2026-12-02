// Host `bash` probe shared by the `*.sh` gates and their self-tests.
//
// Every shell script Kervan ships is a bash script — `#!/usr/bin/env bash`,
// `[[ ]]`, `${BASH_SOURCE[0]}` — and those scripts are the product on
// Linux/macOS. On Windows native, even when WSL (`WindowsApps\bash.exe`) or
// Git Bash is on PATH, the `*.sh` gates cannot run reliably: WSL cannot execute
// Windows temp paths (`C:\...`) and Git Bash lacks POSIX file modes and signal
// delivery. Those suites used to fail with exit 127 / ENOENT / hangs (#826).
//
// Policy: a missing bash is a *skip with a reason*, never a silent pass and
// never a failure. CI always has bash and stays the authority — CI sets
// `KERVAN_REQUIRE_POSIX_SHELL=1` so the probe throws there instead of skipping.
//
// `sh` is deliberately NOT a candidate: probing it would let a dash/busybox
// host (Alpine, slim images) run these bash-only scripts and fail with "Bad
// substitution" — the same unusable message #826 is about.

import { spawnSync } from "node:child_process";

/** Reason reported by every skipped `*.sh` gate; also asserted by the tests. */
export const NO_SHELL =
  "no bash on PATH — the *.sh gates are bash scripts and run in CI";

/** Set to "1" in CI: a missing bash fails loudly instead of skipping. */
export const REQUIRE_ENV = "KERVAN_REQUIRE_POSIX_SHELL";

const DEFAULT_CANDIDATES = ["bash"];

const probes = new Map();

/** True when the environment demands that a missing shell be an error. */
export function requireShell() {
  return process.env[REQUIRE_ENV] === "1";
}

/**
 * Name of a shell that exists on this host, or `null`.
 *
 * Cached per candidate list, so a test can probe an absent name without
 * disturbing the real answer. Never throws: the strict behaviour belongs to
 * the callers that would otherwise *skip* a gate.
 */
export function posixShell(candidates = DEFAULT_CANDIDATES) {
  const key = candidates.join(",");
  if (probes.has(key)) return probes.get(key);
  let found = null;
  if (process.platform !== "win32") {
    for (const candidate of candidates) {
      const probe = spawnSync(candidate, ["-c", "exit 0"], { stdio: "ignore" });
      if (!probe.error && probe.status === 0) {
        found = candidate;
        break;
      }
    }
  }
  probes.set(key, found);
  return found;
}

/**
 * Wraps node:test's `test` so its cases report a skip with `NO_SHELL` instead
 * of running when the host has no bash.
 *
 * The options form is preserved: `test(name, options, fn)` and
 * `test(name, fn)` both work, and a case that is already skipped or todo keeps
 * its own reason. `test.skip`/`.only`/`.todo` are forwarded so a wrapped file
 * can still use them.
 *
 * `strict` defaults to `requireShell()` and is deliberately opt-out: this
 * module's own self-tests pass a shell value they choose (including `null`, to
 * exercise the skip branch) and must do so even in CI, where the ambient probe
 * is strict. A suite that supplies its own shell therefore passes
 * `{ strict: false }`, and only the ambient probe turns a missing bash into an
 * error (#832 review).
 */
export function skipWithoutShell(
  register,
  shell = posixShell(),
  { strict = requireShell() } = {},
) {
  if (!shell && strict) {
    throw new Error(`posix-shell: ${NO_SHELL}, and ${REQUIRE_ENV}=1`);
  }
  const wrapped = (name, ...rest) =>
    shell ? register(name, ...rest) : register(name, ...withSkip(rest));
  // `.only` still *runs* its case, so it needs the same injection — forwarding it
  // raw let a `test.only` in a wrapped suite execute with no bash, which is the
  // exact ENOENT #826 removes. `.skip` and `.todo` never run, so forwarding them
  // untouched keeps the author's own reason (#832 review).
  if (typeof register.only === "function") {
    wrapped.only = shell
      ? register.only
      : (name, ...rest) => register.only(name, ...withSkip(rest));
  }
  for (const key of ["skip", "todo"]) {
    if (typeof register[key] === "function") wrapped[key] = register[key];
  }
  return wrapped;
}

/**
 * node:test's `(name, [options,] fn)` argument list with `NO_SHELL` merged in.
 *
 * A case the author already skipped or marked todo keeps its own reason — and
 * the test is *truthiness*, not presence: `{ skip: false }` (what
 * `skip: cond && "reason"` produces) is not skipped, so it gets the shell
 * reason rather than running unskipped.
 */
function withSkip(rest) {
  const [first, second] = rest;
  if (!first || typeof first !== "object") return [{ skip: NO_SHELL }, first];
  if (first.skip || first.todo) return [first, second];
  return [{ ...first, skip: NO_SHELL }, second];
}
