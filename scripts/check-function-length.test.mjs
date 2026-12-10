// Self-tests for the function-length ratchet — `node --test scripts/check-function-length.test.mjs`
//
// The extractor/checker are pure functions; CLI tests inject a temp allowlist
// and an in-memory function list, so the repo's real baseline is never read
// for measurements and never written to.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

import {
  checkFunctions,
  extractFunctions,
  isScannedSourceFile,
  keyFunctions,
  maskSource,
  runCli,
  validateAllowlist,
} from "./check-function-length.mjs";

const tmpDirs = [];
after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

const rustFixture = [
  "fn short() {",
  "    let x = 1;",
  "}",
  "",
  "fn long() {",
  ...Array.from({ length: 12 }, (_, i) => `    let v${i} = ${i};`),
  "}",
].join("\n");

const tsFixture = [
  "export function short(a: number): number {",
  "  return a;",
  "}",
  "",
  "class Handler {",
  "  async handle(): Promise<void> {",
  ...Array.from({ length: 12 }, (_, i) => `    await step${i}();`),
  "  }",
  "}",
].join("\n");

describe("extractor", () => {
  test("finds a short and a long Rust function with body lengths", () => {
    const found = extractFunctions(rustFixture, "fixture.rs", "rust");
    assert.deepEqual(
      found.map((f) => [f.name, f.lines]),
      [
        ["short", 3],
        ["long", 14],
      ],
    );
  });

  test("finds TypeScript function declarations and methods", () => {
    const found = extractFunctions(tsFixture, "fixture.ts", "ts");
    assert.deepEqual(
      found.map((f) => [f.name, f.lines]),
      [
        ["short", 3],
        ["handle", 14],
      ],
    );
  });

  test("masks braces inside strings and comments", () => {
    const code = 'fn f() { let s = "{ not a brace }"; /* { } */ }';
    const masked = maskSource(code, "rust")[0];
    assert.equal((masked.match(/\{/g) ?? []).length, 1);
    assert.equal((masked.match(/\}/g) ?? []).length, 1);
  });

  test("does not mistake Rust lifetimes for char literals", () => {
    const code = "fn f<'a>(x: &'a str) -> &'a str {\n  x\n}";
    assert.deepEqual(extractFunctions(code, "a.rs", "rust"), [
      { name: "f", line: 1, lines: 3, file: "a.rs" },
    ]);
  });

  test("skips functions inside a Rust mod tests block", () => {
    const code = [
      "fn prod() {",
      "  let a = 1;",
      "}",
      "#[cfg(test)]",
      "mod tests {",
      "  fn huge_test_helper() {",
      ...Array.from({ length: 20 }, (_, i) => `    let v${i} = ${i};`),
      "  }",
      "}",
    ].join("\n");
    const found = extractFunctions(code, "a.rs", "rust");
    assert.deepEqual(
      found.map((f) => f.name),
      ["prod"],
    );
  });

  test("disambiguates same-named functions with a stable suffix", () => {
    const one = { file: "a.rs", name: "call", line: 1, lines: 10 };
    const two = { ...one, line: 20 };
    assert.deepEqual(
      keyFunctions([one, two]).map((f) => f.key),
      ["a.rs::call", "a.rs::call#2"],
    );
  });
});

describe("checker", () => {
  const long = {
    key: "a.rs::long",
    file: "a.rs",
    name: "long",
    line: 1,
    lines: 20,
  };
  const short = {
    key: "a.rs::short",
    file: "a.rs",
    name: "short",
    line: 30,
    lines: 5,
  };
  const reason = "grandfathered pending extraction (#608)";

  test("a new over-limit function fails; under-limit ones are ignored", () => {
    const failures = checkFunctions({
      allowlist: {},
      functions: [long, short],
      maxLines: 10,
    });
    assert.equal(failures.length, 1);
    assert.equal(failures[0].kind, "unlisted");
    assert.equal(failures[0].shortfall, 10);
  });

  test("an allowlisted function at its recorded size passes", () => {
    assert.deepEqual(
      checkFunctions({
        allowlist: { [long.key]: { max: 20, reason } },
        functions: [long, short],
        maxLines: 10,
      }),
      [],
    );
  });

  test("growth past the recorded count fails with the exact delta", () => {
    const failures = checkFunctions({
      allowlist: { [long.key]: { max: 20, reason } },
      functions: [{ ...long, lines: 25 }],
      maxLines: 10,
    });
    assert.equal(failures.length, 1);
    assert.equal(failures[0].kind, "growth");
    assert.equal(failures[0].shortfall, 5);
  });

  test("a malformed baseline is rejected", () => {
    assert.ok(validateAllowlist({ "a.rs::f": { max: 20 } }).length > 0);
    assert.ok(
      validateAllowlist({ "a.rs::f": { max: 20, reason: "#608" } }).length > 0,
    );
    assert.deepEqual(validateAllowlist({ "a.rs::f": { max: 20, reason } }), []);
  });
});

describe("CLI (hermetic)", () => {
  function setup(allowlist, functions) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-flen-"));
    tmpDirs.push(dir);
    const allowlistPath = path.join(dir, "function-length-allowlist.json");
    fs.writeFileSync(allowlistPath, JSON.stringify(allowlist, null, 2) + "\n");
    return {
      allowlistPath,
      invoke: (argv) =>
        runCli(argv, {
          cwd: dir,
          allowlistPath,
          loadFunctions: () => functions,
        }),
      read: () => JSON.parse(fs.readFileSync(allowlistPath, "utf8")),
    };
  }
  const long = {
    key: "a.rs::long",
    file: "a.rs",
    name: "long",
    line: 1,
    lines: 20,
  };

  test("check passes when the long function is pinned", () => {
    const s = setup(
      { [long.key]: { max: 20, reason: "pending split (#608)" } },
      [long],
    );
    const result = s.invoke([]);
    assert.equal(result.exitCode, 0);
    assert.match(result.stdout, /Function-length check passed/);
  });

  test("check fails and names a new over-limit function", () => {
    const s = setup({}, [long]);
    const result = s.invoke(["--threshold", "10"]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /a\.rs::long: 20 lines.*not allowlisted/);
  });

  test("--update refuses growth and leaves the baseline untouched", () => {
    const before = { [long.key]: { max: 20, reason: "pending split (#608)" } };
    const s = setup(before, [{ ...long, lines: 25 }]);
    const result = s.invoke(["--update", "--threshold", "10"]);
    assert.equal(result.exitCode, 2);
    assert.deepEqual(s.read(), before);
  });

  test("--threshold makes a 20-line function over-limit", () => {
    const s = setup({}, [long]);
    assert.equal(s.invoke(["--threshold", "19"]).exitCode, 1);
    assert.equal(s.invoke(["--threshold", "20"]).exitCode, 0);
  });

  test("--threshold=value form is accepted", () => {
    const s = setup({}, [long]);
    assert.equal(s.invoke(["--threshold=10"]).exitCode, 1);
    assert.equal(s.invoke(["--threshold=20"]).exitCode, 0);
  });
});

describe("extractor hard cases", () => {
  const body20 = Array.from({ length: 20 }, (_, i) => `  step${i}();`).join(
    "\n",
  );

  test("a destructure parameter does not close the count early", () => {
    const code = `function f({ a, b }: Opts) {\n${body20}\n}`;
    assert.deepEqual(extractFunctions(code, "x.ts", "ts"), [
      { name: "f", line: 1, lines: 22, file: "x.ts" },
    ]);
  });

  test("a default object parameter does not close the count early", () => {
    const code = `function g(x = {}) {\n${body20}\n}`;
    assert.deepEqual(extractFunctions(code, "x.ts", "ts"), [
      { name: "g", line: 1, lines: 22, file: "x.ts" },
    ]);
  });

  test("a method whose params contain nested parens is detected", () => {
    const code = [
      "class Q {",
      "  tryConsume(sender: string, now: number = Date.now()): boolean {",
      "    return true;",
      "  }",
      "}",
    ].join("\n");
    assert.deepEqual(
      extractFunctions(code, "x.ts", "ts").map((f) => [f.name, f.lines]),
      [["tryConsume", 3]],
    );
  });

  test("a method with a callback-typed parameter is detected", () => {
    const code = [
      "class Q {",
      "  handle(cb: () => void) {",
      ...Array.from({ length: 5 }, (_, i) => `    step${i}();`),
      "  }",
      "}",
    ].join("\n");
    assert.deepEqual(
      extractFunctions(code, "x.ts", "ts").map((f) => [f.name, f.lines]),
      [["handle", 7]],
    );
  });

  test("an arrow inside call parens is measured from its body", () => {
    const code = [
      'client.on("stream", (data) => {',
      ...Array.from({ length: 5 }, (_, i) => `  step${i}();`),
      "});",
    ].join("\n");
    assert.deepEqual(
      extractFunctions(code, "x.ts", "ts").map((f) => [f.name, f.lines]),
      [["<arrow>", 7]],
    );
  });

  test("an expression-bodied arrow measures to the semicolon", () => {
    const code = "const f = (a) =>\n  compute(a);";
    assert.deepEqual(extractFunctions(code, "x.ts", "ts"), [
      { name: "f", line: 1, lines: 2, file: "x.ts" },
    ]);
  });

  test("a Rust array parameter's `;` does not end the scan", () => {
    const code = [
      "fn sign(&self, msg: &[u8; 32]) -> Result<Sig, Error> {",
      "  let a = 1;",
      "  let b = 2;",
      "}",
    ].join("\n");
    assert.deepEqual(extractFunctions(code, "x.rs", "rust"), [
      { name: "sign", line: 1, lines: 4, file: "x.rs" },
    ]);
  });

  test("a Rust const-generic brace does not close the count early", () => {
    const code = `fn f<const N: usize = { 1 }>(x: [u8; N]) {\n${body20}\n}`;
    assert.deepEqual(extractFunctions(code, "x.rs", "rust"), [
      { name: "f", line: 1, lines: 22, file: "x.rs" },
    ]);
  });

  test("regex literals are masked and do not open phantom strings", () => {
    const masked = maskSource(
      'const RE = /["\']/g;\nconst next = "{ still code }";',
      "ts",
    );
    assert.equal((masked[0].match(/\{/g) ?? []).length, 0);
    // the following line still masks its string braces
    assert.equal((masked[1].match(/\{/g) ?? []).length, 0);
    assert.ok(masked[1].includes("const next"));
  });

  test("an unterminated quote stops at the line break", () => {
    const masked = maskSource('const a = "oops;\nfunction f() {', "ts");
    assert.ok(masked[1].includes("function f() {"));
  });

  test("cfg(test) tests.rs module files are not scanned", () => {
    assert.equal(isScannedSourceFile("kervan-core/src/docx/tests.rs"), false);
    assert.equal(isScannedSourceFile("kervan-core/src/foo_tests.rs"), false);
    assert.equal(isScannedSourceFile("ts-ipc/cli.test.ts"), false);
    assert.equal(isScannedSourceFile("kervan-core/tests/ipc.rs"), false);
    assert.equal(isScannedSourceFile("kervan-core/src/main.rs"), true);
  });

  test("tests/ subdirectory companions are not scanned (#996)", () => {
    assert.equal(
      isScannedSourceFile("kervan-core/src/utils/fs/tests/stalled.rs"),
      false,
    );
    assert.equal(
      isScannedSourceFile("kervan-core/src/foo/tests/bar.rs"),
      false,
    );
  });

  test("extension gate: only rs/ts/tsx are parsed (#996)", () => {
    assert.equal(isScannedSourceFile("docs/README.md"), false);
    // .js/.sh are line-counted by check-file-length but not parsed here —
    // intentional divergence, pinned in both suites.
    assert.equal(isScannedSourceFile("scripts/tool.js"), false);
    assert.equal(isScannedSourceFile("scripts/tool.sh"), false);
  });
});
