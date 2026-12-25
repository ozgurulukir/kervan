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
// Two forms count as an invocation: a bare `cargo <subcommand>`, and
// `$CARGO`/`${CARGO} <subcommand>` as the hooks spell it — the form #1225 added
// so the pre-push suite cannot heal Cargo.lock unnoticed. The second needs no
// leading word boundary: `\b\$CARGO` can never match, because `$` is not a word
// character, so the anchor that guards the literal `cargo` alternative silently
// disabled that one and the hook's own calls stayed invisible. `nextest` is a
// lock-resolving subcommand like the rest — `cargo nextest run` resolves the
// same dependency graph as `cargo test` (#1356).
const LOCK_RESOLVING = "build|check|clippy|test|fetch|run|metadata|nextest";
const CARGO_SUBCOMMAND = new RegExp(
  `(?:\\bcargo|\\$\\{?CARGO\\}?)\\s+(?:${LOCK_RESOLVING})\\b`,
  "g",
);
// JS gate tables spell the same invocation as an argv array; stripping quotes
// as prose would hide the POSIX path of `scripts/verify-all.mjs` (#1359 review).
const CARGO_ARGV = new RegExp(
  `\\[\\s*["'](?:cargo|\\$\\{?CARGO\\}?)["']\\s*,\\s*["'](?:${LOCK_RESOLVING})["'][^\\]]*\\]`,
  "g",
);

/** A *quoted* `$CARGO`/`${CARGO}`: an invocation, unlike other quoted text. */
const QUOTED_CARGO = /["'](\$\{?CARGO\}?)["']/g;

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
    // Error messages quote the command they ran; those are not invocations. The
    // exception is a quoted *`$CARGO`*: `"$CARGO" test …` is how the hooks
    // invoke cargo, and stripping that quoted segment along with the prose used
    // to hide the pre-push suite's own cargo calls from this guard (#1356).
    const executable = line
      .replace(QUOTED_CARGO, "$1")
      .replace(/"[^"]*"|'[^']*'/g, "");
    CARGO_SUBCOMMAND.lastIndex = 0;
    return (
      CARGO_SUBCOMMAND.test(executable) && !executable.includes("--locked")
    );
  });
  // JS argv arrays may be wrapped across lines by Prettier; collapse each
  // bracketed literal to one line before applying the array-form scan. This
  // scans the raw text: `logicalLines` already drops shell `#` comments for the
  // prose scan, while stripping `//` here would eat URLs inside string literals.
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

  test("cargo nextest is a lock-resolving subcommand too (#1356)", () => {
    // The pre-push suite runs `cargo nextest run` when nextest is installed; if
    // the subcommand were missing from the list above, that invocation could
    // lose `--locked` and heal Cargo.lock unnoticed.
    assert.deepEqual(unlocked("cargo nextest run --workspace"), [
      "cargo nextest run --workspace",
    ]);
    assert.deepEqual(unlocked("cargo nextest run --workspace --locked"), []);
    assert.deepEqual(unlocked('argv: ["cargo", "nextest", "run"]'), [
      'argv: ["cargo", "nextest", "run"]',
    ]);
  });

  test('a quoted "$CARGO" is an invocation, not prose (#1356)', () => {
    // `"$CARGO" test …` is exactly how .husky/pre-push calls cargo, and the
    // prose-stripping that removes `echo "cargo build failed"` used to remove
    // it as well — so the guard's coverage of that file was nominal.
    assert.deepEqual(unlocked('"$CARGO" test --workspace'), [
      '"$CARGO" test --workspace',
    ]);
    assert.deepEqual(unlocked("'$CARGO' test --workspace"), [
      "'$CARGO' test --workspace",
    ]);
    assert.deepEqual(unlocked('"${CARGO}" nextest run --workspace'), [
      '"${CARGO}" nextest run --workspace',
    ]);
    assert.deepEqual(
      unlocked(
        'XDG_RUNTIME_DIR="$TEST_TMP" "$CARGO" nextest run --workspace --locked --no-fail-fast',
      ),
      [],
    );
    // Quoted prose and a bare subcommand probe are still not invocations.
    assert.deepEqual(unlocked('echo "cargo test is the slow gate"'), []);
    assert.deepEqual(unlocked("command -v cargo-nextest"), []);
    assert.deepEqual(unlocked('[ -x "$HOME/.cargo/bin/cargo-nextest" ]'), []);
    assert.deepEqual(unlocked('echo "$CARGO"'), []);
  });
});
