// ShellCheck over every tracked `*.sh` — `node scripts/check-shell.mjs`
//
// CI used to run `shellcheck $(git ls-files '*.sh')` inline (ci.yml), and that
// same `$(...)` line breaks `npm run verify-all` on Windows native, where
// `npm run` uses cmd.exe and the substitution reaches shellcheck as literal
// tokens, so the documented cross-platform gate would only work on POSIX. CI
// now runs this script with `--require`; it does the same work through git + a
// child process instead.
//
// Where shellcheck is not installed this says so and passes, because a hard
// failure would only teach people that `verify-all` is broken on a fresh
// machine. CI passes `--require`: there, a missing linter must be loud rather
// than a gate that silently scanned nothing.
//
// Three-way precedence (#1203): the lint-staged pre-commit hook is strict and
// runs `shellcheck` directly on staged `*.sh` (missing linter ⇒ commit fails);
// `verify-all` calls this script without `--require` and reports skip-with-
// reason when the linter is absent; CI calls it with `--require`, so the same
// absence fails the build. `scripts/run-sh.mjs` follows the same split for bash.

import { execFileSync, spawnSync } from "node:child_process";
import path from "node:path";

// Anchor at the work-tree root so the gate scans every tracked script no matter
// which directory it is invoked from (`git ls-files` is otherwise cwd-scoped).
const root = execFileSync("git", ["rev-parse", "--show-toplevel"], {
  encoding: "utf8",
}).trim();
const files = execFileSync("git", ["ls-files", "*.sh"], {
  cwd: root,
  encoding: "utf8",
})
  .split("\n")
  .filter(Boolean)
  .map((file) => path.join(root, file));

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

if (files.length === 0) {
  console.log("shellcheck: no tracked *.sh scripts");
  process.exit(0);
}

// Run from the root so shellcheck resolves `source` paths and any repo config
// the same way regardless of the directory the caller invoked us from.
const result = spawnSync("shellcheck", ["--", ...files], {
  cwd: root,
  stdio: "inherit",
});
if (result.error) throw result.error;
if (result.status !== 0) process.exit(result.status ?? 1);
console.log(`shellcheck: ${files.length} scripts clean`);
