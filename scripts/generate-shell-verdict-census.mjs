#!/usr/bin/env node
// Generate (or verify) the shell-safety verdict census from a pre-change tree.
//
// Usage:
//   node scripts/generate-shell-verdict-census.mjs --base <ref> --write
//   node scripts/generate-shell-verdict-census.mjs --base <ref> --compare <ref>
//
// The harness compiles the security module extracted from a git ref in a
// tempdir with only its direct dependencies (thiserror, regex, tracing,
// serde_json, tree-sitter, tree-sitter-bash, tree-sitter-powershell).
// No real ~/.kervan state is read.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { CENSUS_COMMANDS as COMMANDS } from "./census-commands.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CENSUS_TEST = path.join(
  ROOT,
  "kervan-core/src/engine/security/tests/census_tests.rs",
);
const SECURITY_RS = "kervan-core/src/engine/security.rs";
const SECURITY_DIR = "kervan-core/src/engine/security";

const HARNESS_MAIN = `#![allow(unused_crate_dependencies)]

#[macro_export]
macro_rules! log_lifecycle {
    ($level:ident, $($arg:tt)*) => { ::tracing::$level!(kind = "lifecycle", $($arg)*) };
}

pub mod security;

fn main() {
    use std::io::{self, BufRead};
    for line in io::stdin().lock().lines() {
        let line = line.expect("read stdin");
        if line.trim().is_empty() { continue; }
        let cmd: String = serde_json::from_str(&line).expect("json command");
        let kind = security::check_dangerous_command(&cmd)
            .err()
            .and_then(|err| err.command_refusal_kind().map(str::to_string));
        println!("{}", serde_json::json!({ "cmd": cmd, "kind": kind }));
    }
}
`;

const HARNESS_CARGO = `[package]
name = "census-harness"
version = "0.0.0"
edition = "2021"

[dependencies]
thiserror = "2"
regex = "1"
tracing = "0.1"
serde_json = "1"
tree-sitter = "0.27"
tree-sitter-bash = "0.25"
tree-sitter-powershell = "0.26"

[workspace]

[lints.rust]
unused_crate_dependencies = "allow"
`;

function parseArgs(argv) {
  const opts = { base: null, compare: null, write: false };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--base") opts.base = argv[++i];
    else if (argv[i] === "--compare") opts.compare = argv[++i];
    else if (argv[i] === "--write") opts.write = true;
    else throw new Error(`unknown argument: ${argv[i]}`);
  }
  if (!opts.base) throw new Error("--base <ref> is required");
  return opts;
}

function buildHarness(root, sourceDir, cargoTargetDir) {
  fs.mkdirSync(path.join(root, "src"), { recursive: true });
  fs.writeFileSync(path.join(root, "Cargo.toml"), HARNESS_CARGO);
  fs.writeFileSync(path.join(root, "src/main.rs"), HARNESS_MAIN);
  const dest = path.join(root, "src/security");
  fs.mkdirSync(dest, { recursive: true });
  fs.copyFileSync(path.join(sourceDir, SECURITY_RS), path.join(dest, "mod.rs"));
  const copyTree = (from, to) => {
    fs.mkdirSync(to, { recursive: true });
    for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
      if (entry.name === "tests") continue;
      const src = path.join(from, entry.name);
      const dst = path.join(to, entry.name);
      if (entry.isDirectory()) copyTree(src, dst);
      else fs.copyFileSync(src, dst);
    }
  };
  copyTree(path.join(sourceDir, SECURITY_DIR), dest);
  const input = COMMANDS.map((c) => JSON.stringify(c)).join("\n") + "\n";
  const output = execFileSync(
    "cargo",
    ["run", "--quiet", "--manifest-path", path.join(root, "Cargo.toml")],
    {
      input,
      encoding: "utf8",
      env: { ...process.env, CARGO_TARGET_DIR: cargoTargetDir },
    },
  );
  return output
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
}

function fromRef(ref, tmpDir, cargoTargetDir) {
  const dir = path.join(tmpDir, `ref-${ref.replace(/[^a-zA-Z0-9_-]/g, "_")}`);
  fs.mkdirSync(dir, { recursive: true });
  const archive = execFileSync(
    "git",
    ["-C", ROOT, "archive", ref, SECURITY_RS, SECURITY_DIR],
    {
      maxBuffer: 32 * 1024 * 1024,
    },
  );
  execFileSync("tar", ["-x", "-C", dir], { input: archive });
  return buildHarness(dir, dir, cargoTargetDir);
}

function rustString(s) {
  return JSON.stringify(s);
}

function writeCensus(rows) {
  const lines = [
    "// Verdict census generated from the pre-change tree by",
    "// `node scripts/generate-shell-verdict-census.mjs --base <ref> --write`.",
    "// Each row is (command, expected command_refusal_kind); None means allowed.",
    "// Step 1 of #1404 and the PowerShell rows of #1406 must keep these verdicts unchanged.",
    "",
    "use super::super::check_dangerous_command;",
    "",
    "const CENSUS: &[(&str, Option<&str>)] = &[",
    ...rows.map(
      (r) =>
        `    (${rustString(r.cmd)}, ${r.kind === null ? "None" : `Some(${rustString(r.kind)})`}),`,
    ),
    "];",
    "",
    "#[test]",
    "fn pre_change_verdicts_are_unchanged() {",
    "    for (cmd, expected) in CENSUS {",
    "        let actual = check_dangerous_command(cmd)",
    "            .err()",
    "            .and_then(|err| err.command_refusal_kind());",
    '        assert_eq!(actual, *expected, "census command: {cmd}");',
    "    }",
    "}",
    "",
  ];
  fs.writeFileSync(CENSUS_TEST, lines.join("\n"));
  execFileSync("rustfmt", [CENSUS_TEST]);
}

export function printDelta(beforeRows, afterRows) {
  const byCmd = new Map(beforeRows.map((r) => [r.cmd, r.kind]));
  const refusedToAllowed = [];
  const allowedToRefused = [];
  const kindChanged = [];
  for (const r of afterRows) {
    const before = byCmd.get(r.cmd);
    if (before === undefined)
      throw new Error(`missing census command: ${r.cmd}`);
    if (before === null && r.kind !== null)
      allowedToRefused.push([r.cmd, r.kind]);
    else if (before !== null && r.kind === null)
      refusedToAllowed.push([r.cmd, before]);
    else if (before !== r.kind) kindChanged.push([r.cmd, before, r.kind]);
  }
  console.log(
    `Census: ${afterRows.length} commands, ${beforeRows.length} pre-change`,
  );
  console.log(`Allowed -> refused: ${allowedToRefused.length}`);
  for (const [cmd, kind] of allowedToRefused)
    console.log(`  + ${kind}: ${JSON.stringify(cmd)}`);
  console.log(`Refused -> allowed: ${refusedToAllowed.length}`);
  for (const [cmd, kind] of refusedToAllowed)
    console.log(`  - ${kind}: ${JSON.stringify(cmd)}`);
  console.log(`Refusal kind changed: ${kindChanged.length}`);
  for (const [cmd, before, after] of kindChanged) {
    console.log(`  ~ ${before} -> ${after}: ${JSON.stringify(cmd)}`);
  }
  if (
    refusedToAllowed.length > 0 ||
    allowedToRefused.length > 0 ||
    kindChanged.length > 0
  ) {
    process.exitCode = 1;
  }
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-census-"));
  const cargoTargetDir = path.join(ROOT, "kervan-core/target/census-harness");
  try {
    const baseRows = fromRef(opts.base, tmpDir, cargoTargetDir);
    if (opts.write) {
      writeCensus(baseRows);
      console.log(
        `Wrote ${path.relative(ROOT, CENSUS_TEST)} (${baseRows.length} rows from ${opts.base})`,
      );
    }
    if (opts.compare) {
      const compareRows = fromRef(opts.compare, tmpDir, cargoTargetDir);
      printDelta(baseRows, compareRows);
    } else {
      const currentRows = buildHarness(
        path.join(tmpDir, "current"),
        ROOT,
        cargoTargetDir,
      );
      printDelta(baseRows, currentRows);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

const invokedDirectly =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (invokedDirectly) main();
