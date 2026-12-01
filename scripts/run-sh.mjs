// Runs a tracked `*.sh` with the host's bash — `node scripts/run-sh.mjs [--require] [--] <script> [args...]`
//
// `npm run verify-all` used to spell the version-sync gate as
// `bash scripts/release-sync-version.sh --check`, which is unrunnable on
// Windows native (no bash on PATH without Git Bash/WSL) and produced a raw
// "command not found" instead of naming the missing prerequisite (#826).
//
// Same policy as `check-shell.mjs`: without bash this says so and passes,
// because CI always has it and a hard failure here would only teach people that
// `verify-all` is broken on a fresh machine. CI passes `--require` so a missing
// shell there is loud rather than a gate that silently ran nothing.

import { spawnSync } from "node:child_process";
import os from "node:os";
import {
  NO_SHELL,
  REQUIRE_ENV,
  posixShell,
  requireShell,
} from "./posix-shell.mjs";

const USAGE =
  "usage: node scripts/run-sh.mjs [--require] [--] <script.sh> [args...]";

const argv = process.argv.slice(2);
let requireFlag = false;
let index = 0;
// Only the flags before the script are ours: everything after it belongs to
// the script, so a wrapped script may take its own `--require`.
while (index < argv.length) {
  if (argv[index] === "--require") {
    requireFlag = true;
    index += 1;
  } else if (argv[index] === "--") {
    index += 1;
    break;
  } else {
    break;
  }
}

const [script, ...args] = argv.slice(index);
if (!script) {
  console.error(USAGE);
  process.exit(2);
}

// `--require` or the CI env var: either one makes a missing bash an error, so a
// `run-sh.mjs` call added without the flag cannot skip silently in CI (#832
// review).
const strict = requireFlag || requireShell();
const shell = posixShell();
if (!shell) {
  if (strict) {
    console.error(
      `run-sh: ${NO_SHELL}, and ${requireFlag ? "--require was passed" : `${REQUIRE_ENV}=1`}`,
    );
    process.exit(1);
  }
  console.log(`run-sh: skipped ${script} — ${NO_SHELL}`);
  process.exit(0);
}

const result = spawnSync(shell, [script, ...args], { stdio: "inherit" });
if (result.error) {
  console.error(`run-sh: cannot run ${shell}: ${result.error.message}`);
  process.exit(2);
}
if (result.signal) {
  // A killed checker (timeout, OOM) must not read as "0 problems" or as its own
  // drift verdict (exit 1): report it the way a shell does.
  process.exit(128 + (os.constants.signals[result.signal] ?? 15));
}
process.exit(result.status ?? 1);
