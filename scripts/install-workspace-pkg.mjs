#!/usr/bin/env node
// Install one workspace package into the destination, then prune what the repo
// no longer ships (#773) — the Windows/cross-platform port of
// install-workspace-pkg.sh, written as plain Node so the same rules can later
// back the Unix installer too.
//
//   node scripts/install-workspace-pkg.mjs <repo-root> <install-dir> <rel>
//
// Copy and prune live in one file on purpose: the "install set" below must be
// the same list that drives the copy, or the prune quietly eats files the copy
// still writes. A destination built by naive recursive copies only ever
// merges, so a file deleted upstream would survive every future install — and
// a surviving *module* is not inert: ESM/TS resolution never consults the
// repo, so a stale copy can satisfy an import the repo has already deleted
// and boot fine, turning a half-deploy into a false green.
//
// Port notes vs the bash original: the manifest is an in-memory Set, not a
// mktemp file — find/grep needed the temp file, and holding it in memory
// removes the TMPDIR/empty-manifest trap class by construction. Membership is
// compared with forward slashes on every platform (the bash manifest was
// always `/`-separated). On Windows npm's workspace links under node_modules
// are absolute junctions into the clone; they are mirrored by
// install-ts-deps.mjs (fresh links to the destination) and never here — see
// the node_modules/dist prefix skips below.

import fs from "node:fs";
import path from "node:path";

const DRY_RUN = process.env.KERVAN_INSTALL_DRY_RUN === "1";
const NO_PRUNE = process.env.KERVAN_INSTALL_NO_PRUNE === "1";
const COUNTS_FILE = process.env.KERVAN_PRUNE_COUNTS_FILE;

const [repoDir, installDir, rel] = process.argv.slice(2);
// Canonical forward-slash form for every message: install.ps1 passes
// `gateways\web`, install.sh passes `gateways/telegram`, and the output (plus
// anything asserting on it) should not depend on which one called.
const relLabel = rel ? rel.replace(/[\\/]+/g, "/") : rel;

// `$rel` names the destination directory; `..` or an absolute path would let
// the prune walk out of the install root (the same trap install.sh guards on
// the root itself).
if (
  !repoDir ||
  !installDir ||
  !rel ||
  path.isAbsolute(rel) ||
  /^[a-zA-Z]:/.test(rel) ||
  rel.split(/[\\/]/).includes("..")
) {
  console.error(`install-workspace-pkg: refusing REL '${rel ?? ""}'`);
  process.exit(1);
}

const src = path.join(repoDir, rel);
const dst = path.join(installDir, rel);
if (!fs.existsSync(src) || !fs.statSync(src).isDirectory()) process.exit(0);

// A destination that is itself a link is not ours to merge into: replace it.
if (fs.lstatSync(dst, { throwIfNoEntry: false })?.isSymbolicLink()) {
  try {
    fs.unlinkSync(dst);
  } catch {
    console.error(`⚠️  could not unlink ${dst}`);
  }
}
fs.mkdirSync(dst, { recursive: true });

// Sources, subdirectories preserved (cli, gateway, protocol, tui, src, …),
// test files and build artifacts excluded. The walk's failure is fatal: an
// enumeration error would otherwise present as "this package has no sources"
// and let the prune delete the installed ones.
const manifest = new Set();
let copied = 0;
function collectSources(dir, into) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch (err) {
    console.error(
      `install-workspace-pkg: cannot enumerate sources in ${dir}: ${err.message}`,
    );
    process.exit(1);
  }
  for (const entry of entries) {
    const relPath = `${into}${entry.name}`;
    if (entry.name === "node_modules" || entry.name === "dist") continue;
    if (entry.isDirectory()) {
      collectSources(path.join(dir, entry.name), `${relPath}/`);
      continue;
    }
    if (!entry.isFile()) continue;
    if (!/\.(ts|tsx)$/.test(entry.name)) continue;
    if (/\.test\.(ts|tsx)$/.test(entry.name)) continue;
    manifest.add(relPath);
    const from = path.join(dir, entry.name);
    const to = path.join(dst, ...relPath.split("/"));
    fs.mkdirSync(path.dirname(to), { recursive: true });
    fs.copyFileSync(from, to);
    copied += 1;
  }
}
collectSources(src, "");

// Installed wholesale, so the manifest takes whatever the source tree holds:
// web static assets, gateway install hooks, patch-package patches.
for (const sub of ["public", "scripts", "patches"]) {
  const subSrc = path.join(src, sub);
  if (!fs.existsSync(subSrc) || !fs.statSync(subSrc).isDirectory()) continue;
  recordWholesale(subSrc, sub);
  fs.cpSync(subSrc, path.join(dst, sub), { recursive: true, force: true });
}

function recordWholesale(dir, prefix) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    const relPath = `${prefix}/${entry.name}`;
    if (entry.isDirectory()) {
      recordWholesale(path.join(dir, entry.name), relPath);
    } else {
      // Files and links alike: the bash manifest recorded `-type f -o -type l`.
      manifest.add(relPath);
    }
  }
}

// dist bundle directory — always cleared first, so neither an older build nor
// a dist the repo has stopped shipping survives: the generated launcher
// prefers `ts-ipc/dist/kervan.mjs` when it exists, so a retired bundle would
// keep being executed against freshly-copied sources.
try {
  fs.rmSync(path.join(dst, "dist"), { recursive: true, force: true });
} catch {
  console.error(
    `⚠️  could not clear ${path.join(dst, "dist")} — an old bundle may still run`,
  );
}
const distSrc = path.join(src, "dist");
if (fs.existsSync(distSrc)) {
  fs.cpSync(distSrc, path.join(dst, "dist"), { recursive: true, force: true });
}

// Package metadata: the mini workspace root resolves workspaces through it.
for (const meta of ["package.json", "tsconfig.json"]) {
  const metaSrc = path.join(src, meta);
  if (!fs.existsSync(metaSrc)) continue;
  manifest.add(meta);
  fs.copyFileSync(metaSrc, path.join(dst, meta));
}

// Prune deployed-only files. Two subtrees are outside the install set and
// left alone: node_modules, whose per-workspace tree is deleted and
// re-mirrored by install-ts-deps.mjs on every install, and dist, which was
// rebuilt above. Skipped by literal prefix rather than by pattern matching,
// whose metacharacters a `[` or `*` in the install root would defeat.
function destNotEmpty(dir) {
  return fs.readdirSync(dir).length > 0;
}
if (manifest.size === 0 && destNotEmpty(dst)) {
  console.error(
    `install-workspace-pkg: install set for ${relLabel} is empty while ${dst} is not; ` +
      `refusing to prune it (copied ${copied} source file(s))`,
  );
  process.exit(1);
}

let pruned = 0;
let stuck = 0;
let unseen = 0;
let would = 0;
function walkExisting(dir, prefix) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    unseen = 1;
    console.error(
      `⚠️  could not enumerate all of ${dst} — some stale files may remain`,
    );
    return;
  }
  for (const entry of entries) {
    const relPath = `${prefix}${entry.name}`;
    if (entry.name === "node_modules" || entry.name === "dist") continue;
    const abs = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkExisting(abs, `${relPath}/`);
      continue;
    }
    // Files and links: a leftover junction/symlink is prunable exactly like a
    // stale file (the bash `find -type f -o -type l` contract).
    leftover(abs, relPath);
  }
}
function leftover(abs, relPath) {
  if (manifest.has(relPath)) return;
  would += 1;
  // --no-prune is a census: count what would go, change nothing (#778).
  if (NO_PRUNE) return;
  // --dry-run reports each removal but leaves the file in place (#778).
  if (DRY_RUN) {
    console.log(`  pruned stale ${relLabel}/${relPath} (dry run)`);
    return;
  }
  // A leftover that cannot be removed is warned about, not fatal: aborting
  // here would fail the whole install over a file master never touched
  // either, and the previous install's tree is still the better state to be
  // in.
  try {
    fs.rmSync(abs, { force: true });
    pruned += 1;
    console.log(`  pruned stale ${relLabel}/${relPath}`);
  } catch {
    stuck += 1;
    console.error(
      `⚠️  could not remove ${relLabel}/${relPath} — fix its ownership/mode and re-run`,
    );
  }
}
walkExisting(dst, "");

// Directories the prune emptied go too, deepest first, so a package cannot
// accumulate dead directory shells. `node_modules` carries no user data, so
// skipping its subtree is safe here even though the root may contain glob
// metacharacters. Best effort by design: nothing depends on an empty
// directory.
if (!DRY_RUN && !NO_PRUNE) {
  const dirs = [];
  (function collectEmpty(dir, prefix) {
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      if (
        prefix === "" &&
        (entry.name === "node_modules" || entry.name === "dist")
      )
        continue;
      const abs = path.join(dir, entry.name);
      const relPath = `${prefix}${entry.name}`;
      collectEmpty(abs, `${relPath}/`);
      try {
        if (fs.readdirSync(abs).length === 0) {
          dirs.push(abs);
        }
      } catch {
        /* best effort */
      }
    }
  })(dst, "");
  for (const dir of dirs.reverse()) {
    try {
      fs.rmdirSync(dir);
    } catch {
      /* best effort */
    }
  }
}

// Machine-readable contribution to the final banner (#778): never parse the
// human-facing summary above for this. In dry-run/no-prune mode the reported
// count is the census, not the (zero) number of actual removals.
const reported = DRY_RUN || NO_PRUNE ? would : pruned;
if (COUNTS_FILE) {
  try {
    fs.appendFileSync(
      COUNTS_FILE,
      `files=${reported} gateways=0 stuck=${stuck} unreadable=${unseen}\n`,
    );
  } catch {
    /* informational side channel */
  }
}

// One detail string for every mode: a census must not hide an unreadable
// subtree just because no removal was attempted (#778). The census modes
// always report their count; the deleting mode stays bare on a clean run,
// exactly like the bash original.
const details = [];
if (stuck > 0) details.push(`${stuck} could not be removed`);
if (unseen === 1) details.push("some paths unreadable");
const detail = details.length > 0 ? `, ${details.join(", ")}` : "";
const count = NO_PRUNE
  ? `skipped ${would} stale file(s)`
  : DRY_RUN
    ? `dry run: ${would} stale file(s) would be pruned`
    : `pruned ${pruned} stale file(s)`;
const suffix =
  NO_PRUNE || DRY_RUN || pruned > 0 || details.length > 0
    ? ` (${count}${detail})`
    : "";
console.log(`✓ ${relLabel} → ${dst}${suffix}`);
