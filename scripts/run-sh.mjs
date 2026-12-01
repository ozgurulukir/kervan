// Runs a tracked `*.sh` with the host's POSIX shell — `node scripts/run-sh.mjs <script> [args...]`
//
// `npm run verify-all` used to spell the version-sync gate as
// `bash scripts/release-sync-version.sh --check`, which is unrunnable on
// Windows native (no `bash` on PATH without Git Bash/WSL) and produced a raw
// "command not found" instead of naming the missing prerequisite (#826).
//
// Same policy as `check-shell.mjs`: without a shell this says so and passes,
// because CI always has one and a hard failure here would only teach people
// that `verify-all` is broken on a fresh machine. CI passes `--require` so a
// missing shell there is loud rather than a gate that silently ran nothing.

import { spawnSync } from "node:child_process";
import { NO_SHELL, posixShell } from "./posix-shell.mjs";

const requireShell = process.argv.includes("--require");
const [script, ...args] = process.argv
  .slice(2)
  .filter((a) => a !== "--require");

if (!script) {
  console.error(
    "usage: node scripts/run-sh.mjs [--require] <script.sh> [args...]",
  );
  process.exit(2);
}

const shell = posixShell();
if (!shell) {
  if (requireShell) {
    console.error(`run-sh: ${NO_SHELL}, and --require was passed`);
    process.exit(1);
  }
  console.log(`run-sh: skipped ${script} — ${NO_SHELL}`);
  process.exit(0);
}

const result = spawnSync(shell, [script, ...args], { stdio: "inherit" });
if (result.error) throw result.error;
process.exit(result.status ?? 1);
