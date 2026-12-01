// ShellCheck over every tracked `*.sh` — `node scripts/check-shell.mjs`
//
// The CI gate is `shellcheck $(git ls-files '*.sh')` (ci.yml). Reproducing that
// locally with the same `$(...)` line breaks `npm run verify-all` on Windows
// native, where `npm run` uses cmd.exe and the substitution reaches shellcheck
// as literal tokens, so the documented cross-platform gate would only work on
// POSIX. This does the same work through git + a child process instead.
//
// Where shellcheck is not installed this says so and passes, because a hard
// failure would only teach people that `verify-all` is broken on a fresh
// machine. CI passes `--require`: there, a missing linter must be loud rather
// than a gate that silently scanned nothing.

import { execFileSync, spawnSync } from "node:child_process";

const files = execFileSync("git", ["ls-files", "*.sh"], { encoding: "utf8" })
  .split("\n")
  .filter(Boolean);

const requireLinter = process.argv.includes("--require");

const probe = spawnSync("shellcheck", ["--version"], { encoding: "utf8" });
if (probe.error || probe.status !== 0) {
  if (requireLinter) {
    console.error("shellcheck: not installed, and --require was passed");
    process.exit(1);
  }
  console.log(
    "shellcheck: skipped — not installed (CI still enforces every script)",
  );
  process.exit(0);
}

const result = spawnSync("shellcheck", ["--", ...files], { stdio: "inherit" });
if (result.error) throw result.error;
if (result.status !== 0) process.exit(result.status ?? 1);
console.log(`shellcheck: ${files.length} scripts clean`);
