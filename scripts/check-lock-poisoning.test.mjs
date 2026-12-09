// Self-tests for the lock-poisoning guard — `node --test scripts/check-lock-poisoning.test.mjs`
//
// Every test drives `scanSource`/`runCli` directly with synthetic sources
// or injected file lists, so the real tree is only read by the end-to-end
// "the baseline is clean" test.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, test } from "node:test";
import {
  EXEMPT_FILES,
  listSourceFiles,
  runCli,
  scanSource,
} from "./check-lock-poisoning.mjs";

const CLEAN =
  "let n = shared.state.lock().unwrap_or_else(|e| e.into_inner());\n";

describe("scanSource", () => {
  test("flags bare unwrap on lock, read and write guards in prod code", () => {
    const source = [
      "fn a() { let g = m.lock().unwrap(); }",
      "fn b() { let g = r.read().unwrap(); }",
      "fn c() { let g = r.write().unwrap(); }",
    ].join("\n");
    const { hits } = scanSource(source, "x.rs");
    assert.deepEqual(
      hits.map((h) => h.line),
      [1, 2, 3],
    );
  });

  test("tolerates rustfmt wrapping the guard onto its own line", () => {
    const source = "let g = shared\n    .state\n    .lock()\n    .unwrap();\n";
    const { hits } = scanSource(source, "x.rs");
    assert.equal(hits.length, 1);
  });

  test("flags bare .expect(...) on a lock guard like .unwrap()", () => {
    const source = [
      'fn a() { let g = m.lock().expect("hop tracker mutex poisoned"); }',
      'fn b() { let g = r.read().expect("reader"); }',
      'fn c() { let g = r.write().expect("writer"); }',
    ].join("\n");
    const { hits } = scanSource(source, "x.rs");
    assert.deepEqual(
      hits.map((h) => h.line),
      [1, 2, 3],
    );
  });

  test("does not flag the convention form or other unwraps", () => {
    const source = [
      CLEAN,
      "let v = json.parse(x).unwrap();", // not a lock guard
      "let g = m.lock().unwrap_or_else(|e| e.into_inner());",
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 0);
  });

  test("does not flag tokio async locks or I/O read/write (they need await or args)", () => {
    const source = [
      "let g = state.lock().await.unwrap();", // tokio Mutex: poison-free
      "f.read(&mut buf).unwrap();", // io::Read takes an argument
      'f.write_all(b"").unwrap();',
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 0);
  });

  test("skips the test-module region at the end of the file", () => {
    const source = [
      "pub fn prod() { let g = m.lock().unwrap_or_else(|e| e.into_inner()); }",
      "",
      "#[cfg(test)]",
      "mod tests {",
      "    #[test]",
      "    fn t() { let g = m.lock().unwrap(); }",
      "}",
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 0);
  });

  test("skips cfg(all(test, unix)) gated modules too", () => {
    const source = [
      "pub fn prod() -> u32 { 1 }",
      "",
      "#[cfg(all(test, unix))]",
      "mod tests {",
      "    fn t() { let g = m.lock().unwrap(); }",
      "}",
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 0);
  });

  test("flags prod code that appears before a later test module", () => {
    const source = [
      "fn early() { let g = m.lock().unwrap(); }",
      "#[cfg(test)]",
      "mod tests { }",
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 1);
  });

  test("still scans prod code after an early inline test module", () => {
    const source = [
      "#[cfg(test)]",
      "mod tests {",
      "    fn t() { let g = m.lock().unwrap(); }",
      "}",
      "",
      "fn prod() { let g = m.lock().unwrap(); }",
    ].join("\n");
    const { hits } = scanSource(source, "x.rs");
    assert.deepEqual(
      hits.map((h) => h.line),
      [6],
    );
  });

  test("an early out-of-line test module does not hide later prod code", () => {
    const source = [
      "#[cfg(test)]",
      "mod tests;",
      "",
      "fn prod() { let g = m.lock().unwrap(); }",
    ].join("\n");
    assert.equal(scanSource(source, "x.rs").hits.length, 1);
  });
});

describe("runCli", () => {
  test("exits 0 with no violations and reports the exemption count", () => {
    const chunks = [];
    const code = runCli({
      files: ["kervan-core/src/engine/wake.rs", ...EXEMPT_FILES],
      stdout: { write: (s) => chunks.push(s) },
    });
    assert.equal(code, 0);
    assert.match(chunks.join(""), /passed/);
  });

  test("exits 1 and cites file:line for each violation", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-lockguard-"));
    const rel = "kervan-core/src/example.rs";
    fs.mkdirSync(path.join(dir, path.dirname(rel)), { recursive: true });
    fs.writeFileSync(
      path.join(dir, rel),
      "fn a() { let g = m.lock().unwrap(); }\nfn b() { let g = m.lock().unwrap(); }\n",
    );
    const chunks = [];
    const code = runCli({
      root: dir,
      files: [rel],
      stdout: { write: (s) => chunks.push(s) },
    });
    assert.equal(code, 1);
    const out = chunks.join("");
    assert.match(out, /example\.rs:1/);
    assert.match(out, /example\.rs:2/);
    assert.match(out, /into_inner/);
  });

  test("never scans a file on the exemption list", () => {
    // mesh/noise.rs is a documented invariant (§4); even a synthetic bare
    // unwrap there must not fail the gate.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-lockguard-"));
    const rel = [...EXEMPT_FILES][0];
    fs.mkdirSync(path.join(dir, path.dirname(rel)), { recursive: true });
    fs.writeFileSync(
      path.join(dir, rel),
      "fn a() { let g = cs.lock().unwrap(); }\n",
    );
    const chunks = [];
    const code = runCli({
      root: dir,
      files: [rel],
      stdout: { write: (s) => chunks.push(s) },
    });
    assert.equal(code, 0);
    assert.match(chunks.join(""), /1 documented exemption/);
  });
});

describe("the checked-in tree", () => {
  test("is clean: no bare lock-unwraps outside the documented exemption", () => {
    const chunks = [];
    const code = runCli({ stdout: { write: (s) => chunks.push(s) } });
    assert.equal(code, 0, chunks.join(""));
  });

  test("the source listing only covers the daemon src tree", () => {
    const files = listSourceFiles(process.cwd());
    assert.ok(files.length > 100);
    for (const f of files) {
      assert.match(f, /^kervan-core\/src\/.+\.rs$/);
    }
  });
});
