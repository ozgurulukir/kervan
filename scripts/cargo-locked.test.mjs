// Guards every build/test entry point against silent Cargo.lock healing.
// `node --test scripts/cargo-locked.test.mjs`
//
// `--locked` turns lockfile drift into a refusal; without it a local build
// rewrites Cargo.lock and hides the drift until CI's pinned check fails. The
// list below is the executable entry-point set (workflows, npm scripts, the
// pre-commit commands, Make targets, installers and launchers) — not prose in
// docs or CLI remediation messages.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const ENTRY_POINTS = [
  ".github/workflows/ci.yml",
  ".husky/pre-push",
  "package.json",
  "scripts/verify-all.mjs",
  "lint-staged.config.js",
  "Makefile",
  "start.sh",
  "install.sh",
  "install.ps1",
  "ts-ipc/package.json",
  "deploy/windows/verify-install.ps1",
];
// Hooks call cargo through a `$CARGO` path variable; the guard must see that
// form too, or the pre-push suite can heal Cargo.lock unnoticed (#1225 review).
const CARGO_SUBCOMMAND =
  /\b(?:cargo|\$CARGO|\$\{CARGO\})\s+(build|check|clippy|test|fetch|run|metadata)\b/g;
// JS gate tables spell the same invocation as an argv array; stripping quotes
// as prose would hide the POSIX path of `scripts/verify-all.mjs` (#1359 review).
const CARGO_ARGV =
  /\[\s*["'](?:cargo|\$\{?CARGO\}?)["']\s*,\s*["'](?:build|check|clippy|test|fetch|run|metadata|nextest)["'][^\]]*\]/g;

/** Joins backslash continuations and drops comment lines before scanning. */
export function logicalLines(text) {
  const lines = [];
  let pending = "";
  for (const raw of text.split(/\r?\n/)) {
    if (/^\s*#/.test(raw)) continue;
    const line = raw.replace(/\s+#.*$/, "").trim();
    if (!line) continue;
    pending = pending ? `${pending} ${line}` : line;
    if (pending.endsWith("\\")) {
      pending = pending.slice(0, -1).trimEnd();
      continue;
    }
    lines.push(pending);
    pending = "";
  }
  if (pending) lines.push(pending);
  return lines;
}

/** Lines that invoke a lock-resolving cargo subcommand without `--locked`. */
export function unlocked(text) {
  const prose = logicalLines(text).filter((line) => {
    // Error messages quote the command they ran; those are not invocations.
    const executable = line.replace(/"[^"]*"|'[^']*'/g, "");
    CARGO_SUBCOMMAND.lastIndex = 0;
    return (
      CARGO_SUBCOMMAND.test(executable) && !executable.includes("--locked")
    );
  });
  // JS argv arrays may be wrapped across lines by Prettier; collapse each
  // bracketed literal to one line before applying the array-form scan.
  const arrays = text
    .replace(/\[[^\]]*\]/g, (block) => block.replace(/\s+/g, " "))
    .split(/\r?\n/)
    .filter((line) => {
      CARGO_ARGV.lastIndex = 0;
      return CARGO_ARGV.test(line) && !line.includes("--locked");
    });
  return [...new Set([...prose, ...arrays])];
}

describe("cargo entry points refuse lockfile drift", () => {
  test("every lock-resolving cargo invocation carries --locked", () => {
    const offenders = ENTRY_POINTS.flatMap((name) => {
      const text = fs.readFileSync(path.join(ROOT, name), "utf8");
      return unlocked(text).map((line) => `${name}: ${line}`);
    });
    assert.deepEqual(offenders, []);
  });

  test("the detector catches a missing flag and ignores cargo fmt", () => {
    assert.deepEqual(unlocked("cargo build --release --locked"), []);
    assert.deepEqual(
      unlocked("cargo fmt --manifest-path kervan-core/Cargo.toml"),
      [],
    );
    assert.deepEqual(unlocked('Fail "cargo build failed"'), []);
    assert.deepEqual(
      unlocked('argv: ["cargo", "test", "--workspace", "--locked"]'),
      [],
    );
    assert.deepEqual(unlocked('argv: ["cargo", "test", "--workspace"]'), [
      'argv: ["cargo", "test", "--workspace"]',
    ]);
    assert.deepEqual(
      unlocked('argv: [\n  "cargo",\n  "test",\n  "--workspace"\n]'),
      ['argv: [ "cargo", "test", "--workspace" ]'],
    );
    assert.deepEqual(unlocked("cargo test -- --test-threads=2"), [
      "cargo test -- --test-threads=2",
    ]);
    assert.deepEqual(
      unlocked(
        "cargo check --manifest-path kervan-core/Cargo.toml \\\n  --all-features",
      ),
      ["cargo check --manifest-path kervan-core/Cargo.toml --all-features"],
    );
  });
});
