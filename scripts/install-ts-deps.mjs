#!/usr/bin/env node
// Installs the destination workspace's dependencies (#743) — the
// Windows/cross-platform port of install-ts-deps.sh.
//
//   node scripts/install-ts-deps.mjs <repo dir> <install dir> <force:0|1> [entry...]
//
// The destination is a mini workspace root: package.json + package-lock.json
// copied from the repo, one hoisted node_modules, and the workspace links
// (`node_modules/kervan-web -> ../gateways/web`) that npm would have created.
//
// npm's hoisting is not total. Dependencies it cannot hoist live in the
// owning workspace's own node_modules (e.g. the gateways' @types/undici
// trees and web's jsdom, pinned by the lockfile at
// `gateways/*/node_modules/*`). Mirroring only the root tree therefore
// deploys entries whose imports cannot resolve, which is invisible until
// a launcher runs (the #743 failure class). Every workspace tree is
// mirrored, and the install then fails loudly if any launcher entry
// still cannot resolve a package it imports.
//
// Port notes vs the bash original:
// - The repo's own node_modules contains npm workspace links. On POSIX they
//   are relative symlinks (`kervan-web -> ../gateways/web`) and `cp -RP`
//   preserves them; on Windows npm makes them ABSOLUTE junctions into the
//   clone, so copying them verbatim would transplant repo paths into the
//   destination and silently keep the install clone-bound. The mirror
//   therefore skips every absolute-target link and the five workspace links
//   are recreated fresh, pointing INTO THE DESTINATION.
// - Windows links are junctions (`fs.symlinkSync(..., 'junction')`), which
//   need no elevation; junction targets must be absolute, so a moved install
//   root would need a re-install — the same contract as the launcher's
//   pinned KERVAN_HOME.

import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";

const [repoDir, installDir, forceDeps = "0"] = process.argv.slice(2);
const entries = process.argv.slice(5);
if (!repoDir || !installDir) {
  console.error(
    "usage: install-ts-deps.mjs <repo dir> <install dir> <force:0|1> [entry...]",
  );
  process.exit(2);
}

// "<workspace dir>:<package name its node_modules link uses>"
const WORKSPACES = [
  ["ts-ipc", "kervan-ipc"],
  ["gateways/telegram", "kervan-telegram"],
  ["gateways/web", "kervan-web"],
  ["gateways/feishu", "kervan-feishu"],
  ["gateways/whatsapp", "kervan-whatsapp"],
];

// True for links whose target lives outside the mirrored tree — on Windows
// npm's workspace junctions point at the clone by absolute path, and copying
// them would make the destination clone-bound. Relative POSIX links (like the
// .bin shims) stay in place.
function isExternalLink(srcPath) {
  let st;
  try {
    st = fs.lstatSync(srcPath, { throwIfNoEntry: false });
  } catch {
    return false;
  }
  if (!st?.isSymbolicLink()) return false;
  const target = fs.readlinkSync(srcPath);
  return path.isAbsolute(target);
}

// fs.cpSync with a filter that drops external links. Real directories and
// files copy verbatim; relative links are preserved via verbatimSymlinks.
function mirrorTree(from, to) {
  fs.cpSync(from, to, {
    recursive: true,
    force: true,
    verbatimSymlinks: true,
    filter: (srcPath) => {
      if (srcPath === from) return true;
      return !isExternalLink(srcPath);
    },
  });
}

// Stale when the root tree is absent, when the lockfile moved, when asked, or
// when a workspace tree the repo has is missing from the destination — the
// last case is what a pre-#743 install looks like, and it used to be
// invisible.
let destDepsStale = false;
const destNm = path.join(installDir, "node_modules");
if (!fs.existsSync(destNm)) {
  destDepsStale = true;
} else {
  // A missing lockfile on either side counts as "different" (bash `cmp -s`
  // said the same), which makes the mirror rebuild and self-heal.
  const repoLock = path.join(repoDir, "package-lock.json");
  const destLock = path.join(installDir, "package-lock.json");
  const same =
    fs.existsSync(repoLock) &&
    fs.existsSync(destLock) &&
    fs.readFileSync(repoLock).equals(fs.readFileSync(destLock));
  if (!same) destDepsStale = true;
}
if (forceDeps === "1") destDepsStale = true;
for (const [rel] of WORKSPACES) {
  const repoTree = path.join(repoDir, rel, "node_modules");
  const destTree = path.join(installDir, rel, "node_modules");
  if (fs.existsSync(repoTree) && !fs.existsSync(destTree)) destDepsStale = true;
}

fs.copyFileSync(
  path.join(repoDir, "package.json"),
  path.join(installDir, "package.json"),
);
const repoLockFile = path.join(repoDir, "package-lock.json");
if (fs.existsSync(repoLockFile)) {
  fs.copyFileSync(repoLockFile, path.join(installDir, "package-lock.json"));
}
const tsconfigBase = path.join(repoDir, "tsconfig.base.json");
if (fs.existsSync(tsconfigBase)) {
  fs.copyFileSync(tsconfigBase, path.join(installDir, "tsconfig.base.json"));
}

if (destDepsStale) {
  console.log("📦 Installing destination workspace dependencies...");
  fs.rmSync(destNm, { recursive: true, force: true });
  try {
    mirrorTree(path.join(repoDir, "node_modules"), destNm);
  } catch {
    // The bash original falls back to a real npm install in the destination
    // when the copy cannot go through; keep that escape hatch. Node >= 20
    // refuses to spawn .cmd shims directly (EINVAL), so drive npm through
    // node itself whenever the CLI JS can be located next to this node, and
    // only then through the shell.
    const npmCli = path.join(
      path.dirname(process.execPath),
      "node_modules",
      "npm",
      "bin",
      "npm-cli.js",
    );
    const args = [
      "ci",
      "--include=dev",
      "--prefer-offline",
      "--no-audit",
      "--no-fund",
      "--silent",
    ];
    const run = fs.existsSync(npmCli)
      ? spawnSync(process.execPath, [npmCli, ...args], {
          cwd: installDir,
          stdio: "inherit",
        })
      : spawnSync(process.platform === "win32" ? "npm.cmd" : "npm", args, {
          cwd: installDir,
          stdio: "inherit",
          shell: process.platform === "win32",
        });
    if (run.status !== 0) process.exit(run.status ?? 1);
  }
}

// Mirror each workspace's own tree. Cheap (the web gateway's jsdom tree is the largest) and
// idempotent, so it runs even when the hoisted tree was considered fresh: a
// destination installed by an older script has no nested trees at all.
for (const [rel, pkg] of WORKSPACES) {
  const repoTree = path.join(repoDir, rel, "node_modules");
  const destTree = path.join(installDir, rel, "node_modules");
  fs.rmSync(destTree, { recursive: true, force: true });
  if (fs.existsSync(repoTree)) mirrorTree(repoTree, destTree);
  // Workspace links point at the destination's own package directory — on
  // POSIX as a relative symlink (relocatable), on Windows as a junction into
  // the pinned install root (junction targets must be absolute).
  if (fs.existsSync(destNm) && fs.existsSync(path.join(installDir, rel))) {
    const linkPath = path.join(destNm, pkg);
    fs.rmSync(linkPath, { force: true, recursive: true });
    if (process.platform === "win32") {
      fs.symlinkSync(path.join(installDir, rel), linkPath, "junction");
    } else {
      fs.symlinkSync(path.join("..", rel), linkPath, "dir");
    }
  }
}

// Fail at install time, not on the operator's first launcher run: every entry
// the launchers will run must resolve the packages it imports.
if (entries.length > 0) {
  const probe = spawnSync(
    process.execPath,
    [
      path.join(repoDir, "scripts", "check-installed-imports.mjs"),
      "--root",
      installDir,
      ...entries,
    ],
    { stdio: "inherit" },
  );
  if (probe.status !== 0) process.exit(probe.status ?? 1);
}
