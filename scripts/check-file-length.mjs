#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const MAX_LINES = 300;
const ALLOWLIST_PATH = path.resolve("scripts/file-length-allowlist.json");

function listTrackedSourceFiles() {
  const out = execFileSync(
    "git",
    ["ls-files", "*.rs", "*.ts", "*.tsx", "**/*.rs", "**/*.ts", "**/*.tsx"],
    { encoding: "utf8" },
  );
  return out
    .split(/\r?\n/)
    .map((f) => f.trim())
    .filter(Boolean)
    .filter(
      (f) =>
        !f.endsWith(".test.ts") &&
        !f.endsWith(".test.tsx") &&
        !f.startsWith("kervan-core/tests/"),
    );
}

function countLines(filePath) {
  const text = fs.readFileSync(filePath, "utf8");
  if (text.length === 0) return 0;
  return text.split(/\r?\n/).length;
}

const files = listTrackedSourceFiles();
const updateMode = process.argv.includes("--update");

if (updateMode) {
  const next = {};
  for (const file of files.sort()) {
    const lines = countLines(file);
    if (lines > MAX_LINES) {
      next[file] = lines;
    }
  }
  fs.writeFileSync(ALLOWLIST_PATH, JSON.stringify(next, null, 2) + "\n");
  console.log(
    `Updated ${ALLOWLIST_PATH} with ${Object.keys(next).length} files > ${MAX_LINES} lines.`,
  );
  process.exit(0);
}

const allowlist = fs.existsSync(ALLOWLIST_PATH)
  ? JSON.parse(fs.readFileSync(ALLOWLIST_PATH, "utf8"))
  : {};

const failures = [];
for (const file of files) {
  if (!fs.existsSync(file)) continue;
  const lines = countLines(file);
  if (lines <= MAX_LINES) continue;
  const allowed = allowlist[file];
  if (allowed === undefined) {
    failures.push(
      `${file}: ${lines} lines (exceeds ${MAX_LINES}-line limit and is not allowlisted)`,
    );
  } else if (lines > allowed) {
    failures.push(
      `${file}: grew from ${allowed} to ${lines} lines (ratchet violation)`,
    );
  }
}

if (failures.length > 0) {
  console.error("File-length check failed:");
  for (const f of failures) {
    console.error(`  - ${f}`);
  }
  process.exit(1);
}

console.log(
  `File-length check passed (${files.length} production files checked, ${Object.keys(allowlist).length} allowlisted).`,
);
