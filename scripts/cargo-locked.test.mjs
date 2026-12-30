// Guards every build/test entry point against silent Cargo.lock healing.
// `node --test scripts/cargo-locked.test.mjs`
//
// `--locked` turns lockfile drift into a refusal; without it a local build
// rewrites Cargo.lock and hides the drift until CI's pinned check fails. The
// list below is the executable entry-point set (workflows, hooks, Make targets,
// installers and launchers); every tracked package.json's `scripts` is scanned
// structurally as well — not prose in docs or CLI remediation messages.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const ENTRY_POINTS = [
  ".github/workflows/ci.yml",
  ".husky/pre-push",
  "scripts/verify-all.mjs",
  "lint-staged.config.js",
  "Makefile",
  "start.sh",
  "install.sh",
  "install.ps1",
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

/** Every tracked `package.json`, so a workspace script cannot hide. */
export function manifestFiles() {
  return execFileSync("git", ["ls-files", "*package.json"], {
    cwd: ROOT,
    encoding: "utf8",
  })
    .split("\n")
    .filter((file) => file && !file.includes("node_modules/"));
}

/**
 * True when any command segment invokes a lock-resolving cargo subcommand
 * without `--locked`; a flag on one segment must not excuse the next one.
 */
function hasUnlockedInvocation(command) {
  return command.split(/\s*(?:&&|\|\||;|\|)\s*/).some((segment) => {
    // Flags after `--` belong to the built binary, not cargo.
    const cargoArgs = segment.split(/\s+--(?:\s|$)/)[0];
    CARGO_SUBCOMMAND.lastIndex = 0;
    return CARGO_SUBCOMMAND.test(cargoArgs) && !cargoArgs.includes("--locked");
  });
}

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
    return hasUnlockedInvocation(executable);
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

/**
 * Manifest `scripts` values are commands, not prose: `JSON.parse` first, then
 * scan each value directly. Stripping quoted segments here would delete every
 * cargo invocation in package.json before the regex ever ran (#1357).
 */
export function unlockedScripts(text) {
  const manifest = JSON.parse(text);
  return Object.entries(manifest.scripts ?? {}).flatMap(([name, command]) =>
    typeof command === "string" && hasUnlockedInvocation(command)
      ? [`${name}: ${command}`]
      : [],
  );
}

describe("cargo entry points refuse lockfile drift", () => {
  test("every lock-resolving cargo invocation carries --locked", () => {
    const proseOffenders = ENTRY_POINTS.flatMap((name) => {
      const text = fs.readFileSync(path.join(ROOT, name), "utf8");
      return unlocked(text).map((line) => `${name}: ${line}`);
    });
    const manifestOffenders = manifestFiles().flatMap((name) =>
      unlockedScripts(fs.readFileSync(path.join(ROOT, name), "utf8")).map(
        (line) => `${name}: ${line}`,
      ),
    );
    assert.deepEqual([...proseOffenders, ...manifestOffenders], []);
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

  test("manifest scripts are parsed structurally, not as prose (#1357)", () => {
    const manifest = (scripts) => JSON.stringify({ name: "fixture", scripts });
    assert.deepEqual(
      unlockedScripts(
        manifest({
          "generate:ui-types":
            "cargo run -p kervan-web --example export_ui_types",
        }),
      ),
      ["generate:ui-types: cargo run -p kervan-web --example export_ui_types"],
    );
    assert.deepEqual(
      unlockedScripts(
        manifest({
          lint: "eslint . --ext .ts,.tsx && cargo clippy --workspace --locked -- -D warnings",
          check:
            "cargo check --workspace --all-targets --all-features --locked",
          test: 'tsx --test "src/**/*.test.ts"',
          format: "prettier --write . && cargo fmt --all",
        }),
      ),
      [],
    );
    // A flag on one command in a chain must not excuse the next one.
    assert.deepEqual(
      unlockedScripts(
        manifest({ chain: "cargo check --locked && cargo build --release" }),
      ),
      ["chain: cargo check --locked && cargo build --release"],
    );
    // `--locked` after `--` goes to the built binary, not to cargo.
    assert.deepEqual(
      unlockedScripts(manifest({ run: "cargo run -p foo -- --locked" })),
      ["run: cargo run -p foo -- --locked"],
    );
    assert.deepEqual(
      unlockedScripts(manifest({ run: "cargo run -p foo --locked -- --flag" })),
      [],
    );
  });

  test("dropping --locked from any manifest script turns the guard red", () => {
    const manifests = manifestFiles();
    assert.ok(manifests.includes("package.json"));
    assert.ok(manifests.includes("ts-ipc/package.json"));
    let mutations = 0;
    for (const name of manifests) {
      const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, name), "utf8"));
      for (const [script, command] of Object.entries(pkg.scripts ?? {})) {
        if (typeof command !== "string" || !command.includes(" --locked")) {
          continue;
        }
        CARGO_SUBCOMMAND.lastIndex = 0;
        if (!CARGO_SUBCOMMAND.test(command)) continue;
        const mutated = JSON.stringify({
          ...pkg,
          scripts: {
            ...pkg.scripts,
            [script]: command.replaceAll(" --locked", ""),
          },
        });
        assert.ok(
          unlockedScripts(mutated).some((line) =>
            line.startsWith(`${script}: `),
          ),
          `${name}:${script} can lose --locked without the guard noticing`,
        );
        mutations += 1;
      }
    }
    assert.ok(mutations > 0, "no manifest script carries --locked");
  });
});
