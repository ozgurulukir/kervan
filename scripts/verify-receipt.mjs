#!/usr/bin/env node
// verify-all receipt — proof that `npm run verify-all` ran every gate on one
// exact tree, so the git hooks can skip re-running the same gates (#1553).
//
// One tree used to be verified up to four times before it reached master:
// `verify-all` (the last step before a push, AGENTS.md §2), the pre-commit
// `lint-staged` clippy on every commit, the pre-push `cargo nextest run
// --workspace` (6-8 minutes), and CI. A chain step makes 2-4 commits and 1-2
// pushes, so the same Rust suite ran three times per step.
//
// The receipt is keyed by TREE, never by time alone. `verify-all` records the
// tree its work would commit — `git write-tree` of HEAD plus every working-tree
// change, computed in a throwaway index — and `.husky/pre-push` compares that
// against the tree of each commit it is about to push. A green run five minutes
// ago says nothing about different bytes; the same tree says the gates did run
// on exactly these bytes.
//
// The file is line-oriented (`key value`) so the POSIX shell hook reads it with
// awk and needs no node in its own decision path:
//
//   tree <40-hex>     the verified tree
//   expires <epoch>   seconds since the epoch; the receipt is dead after this
//   ok 1              written only by a fully green run
//   gates <n>         how many gates the run covered (for the log line)
//
// Modes:
//   (none) | write    record the work tree's would-be tree
//   show              print the receipt; exit 1 when there is none
//   covers <tree>...  exit 0 + "covered" when the receipt covers every tree
//
// Exit codes: 0 ok/covered, 1 not covered or unusable, 2 usage error.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

/** Repo-root-relative path of the receipt. Gitignored (`.kervan/` is state). */
export const RECEIPT_RELATIVE = ".kervan/verify-receipt";

/** How long a receipt stays valid. A push follows `verify-all` within minutes. */
export const RECEIPT_TTL_MS = 60 * 60 * 1000;

const ROOT = path.resolve(import.meta.dirname, "..");

function git(root, args, env) {
  return execFileSync("git", args, {
    cwd: root,
    env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

/**
 * Variables that describe *which* repository the caller is in. A git hook
 * inherits them, and in a linked worktree `GIT_DIR` is an absolute path into
 * the shared gitdir — the exact inheritance that let a fixture's `git init`
 * flip `core.bare` on the real checkout (#1552). Every git call this module
 * makes re-derives its repository from `cwd` instead.
 */
const GIT_CONTEXT_ENV = [
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_COMMON_DIR",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
  "GIT_PREFIX",
];

function baseEnv() {
  const env = { ...process.env };
  for (const key of GIT_CONTEXT_ENV) delete env[key];
  return env;
}

function scratchEnv(indexFile) {
  return { ...baseEnv(), GIT_INDEX_FILE: indexFile };
}

/**
 * The tree a commit of the current work tree would have: the staged content plus
 * every unstaged change to a tracked file.
 *
 * Untracked files are deliberately not part of it. A receipt is compared with
 * the tree of the commit being pushed, which cannot contain a file nobody
 * committed, and an agent worktree is full of untracked scratch (reports,
 * scratch scripts) that would otherwise make every receipt miss.
 *
 * Computed in a throwaway copy of the real index, so a half-staged index at
 * push time is read as it is and never modified. Returns null when the tree
 * cannot be computed (not a git checkout, unborn HEAD, git missing): the caller
 * must then behave as if no receipt exists.
 */
export function worktreeTree(root = ROOT) {
  let scratch = null;
  try {
    scratch = fs.mkdtempSync(path.join(os.tmpdir(), "verify-receipt-"));
    const index = path.join(scratch, "index");
    const env = scratchEnv(index);
    const realIndex = path.resolve(
      root,
      git(root, ["rev-parse", "--git-path", "index"], baseEnv()).trim(),
    );
    if (fs.existsSync(realIndex)) fs.copyFileSync(realIndex, index);
    else git(root, ["read-tree", "HEAD"], env);
    git(root, ["add", "-u"], env);
    const tree = git(root, ["write-tree"], env).trim();
    return /^[0-9a-f]{40}$/.test(tree) ? tree : null;
  } catch {
    return null;
  } finally {
    if (scratch) fs.rmSync(scratch, { recursive: true, force: true });
  }
}

/** Parses the receipt file; null when it is missing or not a valid receipt. */
export function readReceipt(root = ROOT) {
  let text = null;
  try {
    text = fs.readFileSync(path.join(root, RECEIPT_RELATIVE), "utf8");
  } catch {
    return null;
  }
  const fields = new Map();
  for (const line of text.split("\n")) {
    const [key, value] = line.trim().split(/\s+/);
    if (key && value !== undefined) fields.set(key, value);
  }
  const tree = fields.get("tree") ?? "";
  const expires = Number(fields.get("expires"));
  const gates = Number(fields.get("gates") ?? "0");
  if (!/^[0-9a-f]{40}$/.test(tree)) return null;
  if (!Number.isInteger(expires) || expires <= 0) return null;
  return { tree, expires, ok: fields.get("ok") === "1", gates };
}

/**
 * Records a green run. `tree` defaults to the work tree's would-be tree; the
 * function returns null (and writes nothing) when that cannot be computed.
 */
export function writeReceipt({
  root = ROOT,
  tree = worktreeTree(root),
  gates = 0,
  now = Date.now(),
  ttlMs = RECEIPT_TTL_MS,
} = {}) {
  if (!tree) return null;
  const expires = Math.floor((now + ttlMs) / 1000);
  const file = path.join(root, RECEIPT_RELATIVE);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(
    file,
    `tree ${tree}\nexpires ${expires}\nok 1\ngates ${gates}\n`,
  );
  return { tree, expires, ok: true, gates };
}

/**
 * Records a green `verify-all` run and reports the outcome. It never throws: a
 * receipt is an optimisation, and failing to write one must not turn a green run
 * red — the hooks simply run the gates again.
 */
export function recordGreenRun({
  root = ROOT,
  gates = 0,
  report = console.error,
} = {}) {
  try {
    const receipt = writeReceipt({ root, gates });
    if (!receipt) {
      report("verify-all: receipt not written (no tree to name)");
      return null;
    }
    const until = new Date(receipt.expires * 1000).toISOString();
    report(
      `verify-all: receipt written for tree ${receipt.tree} (valid until ${until})`,
    );
    return receipt;
  } catch (error) {
    report(`verify-all: receipt not written (${error.message})`);
    return null;
  }
}

/**
 * True only when a green, unexpired receipt names the tree of every commit
 * being pushed. Any doubt — no receipt, another tree, an expiry in the past —
 * is false, which leaves the full gate running.
 */
export function covers(receipt, trees, now = Date.now()) {
  if (!receipt || receipt.ok !== true) return false;
  if (!Number.isInteger(receipt.expires)) return false;
  if (Math.floor(now / 1000) >= receipt.expires) return false;
  if (trees.length === 0) return false;
  return trees.every((tree) => tree === receipt.tree);
}

function cli(argv) {
  const [mode = "write", ...rest] = argv;
  // The CLI answers about the checkout it is run in: `verify-all` runs from the
  // repository root and git runs a hook from the worktree root, so `cwd` is the
  // repository the receipt belongs to. The module's own default (this script's
  // repository) is right for an import from `verify-all.mjs` and wrong here.
  const root = process.cwd();
  if (mode === "write") {
    const receipt = writeReceipt({ root, gates: Number(rest[0] ?? 0) });
    if (!receipt) {
      console.error("verify-receipt: cannot compute the work tree's tree");
      return 1;
    }
    console.error(`verify-receipt: tree ${receipt.tree}`);
    return 0;
  }
  if (mode === "show") {
    const receipt = readReceipt(root);
    if (!receipt) {
      console.error("verify-receipt: no receipt");
      return 1;
    }
    console.log(
      `tree ${receipt.tree}\nexpires ${receipt.expires}\nok ${receipt.ok ? 1 : 0}\ngates ${receipt.gates}`,
    );
    return 0;
  }
  if (mode === "covers") {
    if (covers(readReceipt(root), rest)) {
      console.log("covered");
      return 0;
    }
    return 1;
  }
  console.error("usage: verify-receipt.mjs [write|show|covers <tree>...]");
  return 2;
}

const invoked =
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invoked) process.exit(cli(process.argv.slice(2)));
