// Tests for the verify-all receipt — `node --test scripts/verify-receipt.test.mjs`
//
// The receipt is the one thing that lets `.husky/pre-push` skip a suite, so its
// failure modes are what matter: a receipt for a *different* tree, an expired
// one, one without `ok`, or a malformed file must all read as "not covered" and
// leave the full gate running. `scripts/pre-push-hook.test.mjs` proves the hook
// honours the same answer.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";
import {
  RECEIPT_RELATIVE,
  RECEIPT_TTL_MS,
  covers,
  readReceipt,
  recordGreenRun,
  worktreeTree,
  writeReceipt,
} from "./verify-receipt.mjs";

const fixtures = [];

after(() => {
  for (const dir of fixtures) fs.rmSync(dir, { recursive: true, force: true });
});

/** A throwaway repo whose own git calls never see the caller's git context. */
function repo() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "verify-receipt-test-"));
  fixtures.push(dir);
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith("GIT_")) delete env[key];
  }
  const git = (...args) =>
    execFileSync("git", args, { cwd: dir, env, encoding: "utf8" }).trim();
  git("init", "--quiet");
  git("config", "user.email", "test@example.com");
  git("config", "user.name", "test");
  git("config", "commit.gpgsign", "false");
  return { dir, git };
}

function commit({ dir, git }, message, files) {
  for (const [name, contents] of Object.entries(files)) {
    const full = path.join(dir, name);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, contents);
  }
  git("add", "-A");
  git("commit", "--quiet", "-m", message);
  return git("rev-parse", "HEAD^{tree}");
}

describe("worktreeTree", () => {
  test("a clean checkout's tree is HEAD's tree", () => {
    const fixture = repo();
    const head = commit(fixture, "base", { "a.txt": "a\n" });
    assert.equal(worktreeTree(fixture.dir), head);
  });

  test("an uncommitted change lands in the would-be tree", () => {
    const fixture = repo();
    const head = commit(fixture, "base", { "a.txt": "a\n" });
    fs.writeFileSync(path.join(fixture.dir, "a.txt"), "changed\n");
    const dirty = worktreeTree(fixture.dir);
    assert.notEqual(dirty, head);
    // The tree the same content produces once committed: the receipt is written
    // before the commit and read after it, so these must be the same value.
    assert.equal(dirty, commit(fixture, "change", {}));
  });

  test("an untracked file is not part of the tree, a staged one is", () => {
    // An agent worktree carries untracked scratch; the commit being pushed
    // cannot contain it, so a receipt that counted it would never match.
    const fixture = repo();
    const head = commit(fixture, "base", { "a.txt": "a\n" });
    fs.writeFileSync(path.join(fixture.dir, "scratch.md"), "notes\n");
    assert.equal(worktreeTree(fixture.dir), head);
    fixture.git("add", "scratch.md");
    assert.notEqual(worktreeTree(fixture.dir), head);
  });

  test("ignored files are not part of the tree", () => {
    const fixture = repo();
    fs.writeFileSync(path.join(fixture.dir, ".gitignore"), "target/\n");
    const head = commit(fixture, "base", { "a.txt": "a\n" });
    fs.mkdirSync(path.join(fixture.dir, "target"), { recursive: true });
    fs.writeFileSync(path.join(fixture.dir, "target", "junk"), "junk\n");
    assert.equal(worktreeTree(fixture.dir), head);
  });

  test("a directory that is not a repository yields null", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "verify-receipt-nogit-"));
    fixtures.push(dir);
    assert.equal(worktreeTree(dir), null);
  });
});

describe("readReceipt and covers", () => {
  test("a written receipt round-trips and covers its own tree", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    const now = 1_700_000_000_000;
    const written = writeReceipt({ root: fixture.dir, tree, gates: 14, now });
    assert.equal(written.expires, Math.floor((now + RECEIPT_TTL_MS) / 1000));
    const receipt = readReceipt(fixture.dir);
    assert.deepEqual(receipt, {
      tree,
      expires: written.expires,
      ok: true,
      gates: 14,
    });
    assert.equal(covers(receipt, [tree], now), true);
  });

  test("the file is line-oriented for the shell hook", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    writeReceipt({ root: fixture.dir, tree, gates: 3 });
    const lines = fs
      .readFileSync(path.join(fixture.dir, RECEIPT_RELATIVE), "utf8")
      .trim()
      .split("\n");
    assert.equal(lines[0], `tree ${tree}`);
    assert.match(lines[1], /^expires \d+$/);
    assert.equal(lines[2], "ok 1");
    assert.equal(lines[3], "gates 3");
  });

  test("another tree, a second tree in the same push, or an empty push is not covered", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    const other = commit(fixture, "next", { "b.txt": "b\n" });
    const now = 1_700_000_000_000;
    const receipt = writeReceipt({ root: fixture.dir, tree, now });
    assert.equal(covers(receipt, [other], now), false);
    assert.equal(covers(receipt, [tree, other], now), false);
    assert.equal(covers(receipt, [], now), false);
    assert.equal(covers(null, [tree], now), false);
  });

  test("an expired receipt is not covered", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    const now = 1_700_000_000_000;
    const receipt = writeReceipt({ root: fixture.dir, tree, now });
    const afterExpiry = (receipt.expires + 1) * 1000;
    assert.equal(covers(receipt, [tree], receipt.expires * 1000 - 1), true);
    assert.equal(covers(receipt, [tree], afterExpiry), false);
  });

  test("a receipt without ok, a truncated one, and a missing file all read as null or uncovered", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    const file = path.join(fixture.dir, RECEIPT_RELATIVE);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const expires = Math.floor(Date.now() / 1000) + 600;
    fs.writeFileSync(file, `tree ${tree}\nexpires ${expires}\ngates 1\n`);
    const noOk = readReceipt(fixture.dir);
    assert.equal(noOk.ok, false);
    assert.equal(covers(noOk, [tree]), false);
    fs.writeFileSync(file, `tree ${tree}\nexpires not-a-number\nok 1\n`);
    assert.equal(readReceipt(fixture.dir), null);
    fs.writeFileSync(file, "garbage\n");
    assert.equal(readReceipt(fixture.dir), null);
    fs.rmSync(file);
    assert.equal(readReceipt(fixture.dir), null);
  });
});

describe("recordGreenRun", () => {
  test("a green run reports the tree it verified", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    const lines = [];
    const receipt = recordGreenRun({
      root: fixture.dir,
      gates: 5,
      report: (line) => lines.push(line),
    });
    assert.equal(receipt.tree, tree);
    assert.equal(receipt.gates, 5);
    assert.ok(
      lines.some((line) => line.includes(`receipt written for tree ${tree}`)),
      lines,
    );
  });

  test("a directory that is not a repository reports instead of throwing", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "verify-receipt-nogit-"));
    fixtures.push(dir);
    const lines = [];
    assert.equal(
      recordGreenRun({ root: dir, report: (line) => lines.push(line) }),
      null,
    );
    assert.ok(
      lines.some((line) => line.includes("receipt not written")),
      lines,
    );
  });
});

describe("cli", () => {
  const run = (args, cwd) =>
    execFileSync(
      process.execPath,
      [path.join(import.meta.dirname, "verify-receipt.mjs"), ...args],
      { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
    );

  test("write then covers answers on stdout", () => {
    const fixture = repo();
    const tree = commit(fixture, "base", { "a.txt": "a\n" });
    run(["write", "7"], fixture.dir);
    assert.equal(run(["covers", tree], fixture.dir).trim(), "covered");
    assert.match(run(["show"], fixture.dir), /^tree [0-9a-f]{40}$/m);
    assert.throws(() => run(["covers", "0".repeat(40)], fixture.dir));
  });
});
