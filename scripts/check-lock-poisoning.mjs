#!/usr/bin/env node
// Lock-poisoning convention guard — policy: AGENTS.md §4.
//
// A poisoned std::sync lock stays poisoned forever: every later reader
// panics too, so one panicked thread can cascade through the daemon.
// The convention is `lock().unwrap_or_else(|e| e.into_inner())` for
// plain state locks; bare `.unwrap()` is reserved for invariants where
// a poisoned lock really is unrecoverable corruption (e.g. the Noise
// transport's crypto state, which documents its own exemption).
//
// What this scans: every tracked `kervan-core/src/**/*.rs` file, prod
// region only — everything before the first `#[cfg(test)]` /
// `#[cfg(all(test, ...))] mod` declaration. Repo convention keeps test
// modules at the END of the file (AGENTS.md §4), so that first
// declaration marks the boundary; a prod module placed after a test
// module is outside this scan by construction.
//
// What is flagged: bare `.lock().unwrap()`, `.read().unwrap()`,
// `.write().unwrap()` on no-argument calls — the sync primitives'
// shapes. Tokio's async locks (`lock().await...`) are poison-free and
// never match; I/O `read`/`write` take arguments, so they never match
// the bare-paren form either.
//
// clippy.toml `disallowed-methods` cannot do this: clippy runs with
// --all-targets, so the lint would also fire on the ~82 legitimate
// test-code lock-unwraps and fail CI.
//
// Exit codes: 0 ok, 1 violation found, 2 usage error.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

/** Files whose bare lock-unwraps are deliberate invariants (see §4). */
export const EXEMPT_FILES = new Set(["kervan-core/src/mesh/noise.rs"]);

const SRC_ROOT = "kervan-core/src";
const BARE_PATTERNS = [
  /\.lock\(\)\.unwrap\(\)/,
  /\.read\(\)\.unwrap\(\)/,
  /\.write\(\)\.unwrap\(\)/,
  // `.expect("...")` on a lock guard is the same bare acquire with a
  // message - it panics on poison exactly like .unwrap() does.
  /\.lock\(\)\.expect\(/,
  /\.read\(\)\.expect\(/,
  /\.write\(\)\.expect\(/,
];
const CFG_TEST_MOD = /^\s*#\s*\[cfg\((?:all\()?test/;

/**
 * Whole-file test modules: the repo splits a `foo.rs` test suite into
 * `foo_tests.rs` (or a `tests/` dir), declared under `#[cfg(test)]` in
 * the sibling module file — so the test file itself carries no cfg
 * attribute and the in-file boundary heuristic cannot see it.
 */
const TEST_FILE = /(?:^|\/)(?:tests|[^/]+_tests)\.rs$|\/tests\//;

/**
 * Collapse rustfmt-wrapped method chains into single logical rows so a
 * `.lock()` on one line and a `.unwrap()` on the next still match.
 * A row continues while its text ends open (`.`, `(`, `?`, `,`) or the
 * next line starts a member access. Returns rows keyed by the original
 * line the chain starts on.
 */
function collapseChains(lines) {
  const rows = [];
  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    if (
      rows.length > 0 &&
      (trimmed.startsWith(".") ||
        /[.(?]\s*$|,\s*$/.test(rows[rows.length - 1].text))
    ) {
      rows[rows.length - 1].text += trimmed;
    } else {
      rows.push({ line: i + 1, text: trimmed });
    }
  }
  return rows;
}

/**
 * Flag bare lock-unwraps in the prod region of one Rust source string.
 * The prod region ends at the first `#[cfg(test)]`-style `mod`
 * declaration (test modules live at the end of the file by convention).
 * Returns `{ file, hits: [{ line, text }] }` — `hits` is empty when clean.
 */
export function scanSource(source, filePath) {
  const lines = source.split("\n");
  let prodEnd = lines.length;
  for (let i = 0; i < lines.length; i++) {
    // Boundary = a cfg(test) attribute whose `mod` declaration follows
    // immediately (the next non-empty line). A `#[cfg(test)]` on some other
    // item (a helper fn, a field) is not a module boundary — cutting there
    // would hide prod code that comes after it.
    if (CFG_TEST_MOD.test(lines[i])) {
      const next = lines.slice(i + 1).find((l) => l.trim() !== "");
      if (
        next !== undefined &&
        /^\s*(pub(\s*\([^)]*\))?\s+)?mod\s/.test(next)
      ) {
        prodEnd = i;
        break;
      }
    }
  }
  const hits = [];
  for (const row of collapseChains(lines.slice(0, prodEnd))) {
    if (BARE_PATTERNS.some((re) => re.test(row.text))) {
      hits.push({ line: row.line, text: row.text });
    }
  }
  return { file: filePath, hits };
}

/** Every tracked Rust source under the daemon's src tree. */
export function listSourceFiles(root) {
  const out = execFileSync(
    "git",
    ["ls-files", `${SRC_ROOT}/*.rs`, `${SRC_ROOT}/**/*.rs`],
    { cwd: root, encoding: "utf8" },
  );
  return [...new Set(out.split("\n").filter(Boolean))];
}

export function runCli({
  root = process.cwd(),
  files = listSourceFiles(root),
  stdout = process.stdout,
} = {}) {
  const violations = [];
  for (const rel of files) {
    if (EXEMPT_FILES.has(rel) || TEST_FILE.test(rel)) continue;
    const source = fs.readFileSync(path.join(root, rel), "utf8");
    const { hits } = scanSource(source, rel);
    for (const hit of hits)
      violations.push(
        `${rel}:${hit.line}: bare unwrap on a lock guard (${hit.text})`,
      );
  }
  if (violations.length > 0) {
    for (const v of violations) stdout.write(`${v}\n`);
    stdout.write(
      `\n${violations.length} bare lock-unwrap(s) in prod code. Use lock().unwrap_or_else(|e| e.into_inner()) so one panicked thread cannot cascade (AGENTS.md §4). Crypto-state invariants are exempt via EXEMPT_FILES.\n`,
    );
    return 1;
  }
  stdout.write(
    `Lock-poisoning check passed (no bare lock-unwraps in prod code; ${EXEMPT_FILES.size} documented exemption(s)).\n`,
  );
  return 0;
}

function main() {
  if (process.argv.length > 2) {
    console.error(
      "usage: node scripts/check-lock-poisoning.mjs (no arguments)",
    );
    process.exit(2);
  }
  process.exit(runCli({}));
}

// Only run when executed directly — the self-test imports the exports.
if (import.meta.url === `file://${process.argv[1]}`) {
  main();
}
