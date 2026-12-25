#!/usr/bin/env node
// File-length ratchet — policy: docs/policies/file-length.md
//
// Every tracked production source file (*.rs, *.ts, *.tsx, *.js, *.mjs,
// *.cjs, *.sh, *.ps1 — excluding *.test.*, *_tests.rs / tests.rs companions,
// and kervan-core/tests/; #990 aligns this with check-function-length.mjs)
// must stay
// at or below
// MAX_LINES. Files that are already over that line are pinned in
// scripts/file-length-allowlist.json and may only shrink from there.
//
// Modes (exactly one per invocation):
//
//   (default)                     check the tree against the allowlist
//                                 and the global budget in
//                                 scripts/file-length-budget.json
//   --update                      refresh the allowlist — it may only LOWER
//                                 an entry to the file's current size, or
//                                 REMOVE it once the file is back under the
//                                 limit. Growth and new over-limit files are
//                                 refused and nothing is written.
//   --override <path> --reason "<why> (#NNN)"
//                                 record ONE deliberate exception. Written as
//                                 {"max": <lines>, "reason": <why>} so the
//                                 justification lives next to the number.
//                                 Plain numbers (the legacy shape) are still
//                                 accepted and never rewritten in bulk. Every
//                                 cap, whatever its shape, must be a positive
//                                 integer.
//   --raise-budget <n> --reason "<why> (#NNN)"
//                                 raise the global budget. Deliberately not
//                                 reachable from --update. The reason is
//                                 recorded durably as "raised_reason" in the
//                                 budget file, next to the number it raised.
//
// A reason is prose plus an issue reference: it must name an issue (#NNN) AND
// carry at least MIN_REASON_PROSE characters of explanation beyond it, so
// --reason "#999" is not a reason.
//
// The allowlist must be a JSON object at the top level, and a malformed entry is
// fatal in check mode too (exit 1) — a corrupted baseline must never produce a
// green CI run.
//
// Neither --update nor --override may produce a baseline whose allowlist total
// exceeds the global budget: growth has to be paid for by shrinking something
// else (or, rarely and loudly, by --raise-budget).
//
// Exit codes: 0 ok, 1 policy violation (including a malformed baseline while
// checking), 2 usage error / refusal to write.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  isTestCompanion,
  runCli as runFunctionCli,
} from "./check-function-length.mjs";

export const MAX_LINES = 300;
export const ALLOWLIST_REL_PATH = "scripts/file-length-allowlist.json";
export const BUDGET_REL_PATH = "scripts/file-length-budget.json";
export const ISSUE_REF = /#\d+/;
/** Minimum non-whitespace, non-issue-ref characters a reason must carry. */
export const MIN_REASON_PROSE = 8;

/** Human-readable thousands separators ("149741" -> "149,741"). */
export function fmtNum(n) {
  return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** Always-signed integer ("+12", "-3", "+0"). */
export function signed(n) {
  return `${n >= 0 ? "+" : ""}${n}`;
}

// ---------------------------------------------------------------------------
// Entry shapes — a legacy plain number or { max, reason }
// ---------------------------------------------------------------------------

/**
 * Line cap for an allowlist entry, or null when the entry is malformed.
 *
 * BOTH shapes must carry a *positive* integer. A plain number used to be
 * accepted with no sign check, which meant a single hand-written
 * `"some/path.rs": -1000` entry silently minted 1,000 lines of budget headroom —
 * enough to make `--override` (the budget raise) reachable without
 * `--raise-budget`. A cap is a line count; it can never be zero or negative.
 */
export function getMax(entry) {
  if (typeof entry === "number") {
    return Number.isInteger(entry) && entry > 0 ? entry : null;
  }
  if (entry && typeof entry === "object" && !Array.isArray(entry)) {
    return Number.isInteger(entry.max) && entry.max > 0 ? entry.max : null;
  }
  return null;
}

/** Reason string for an allowlist entry, or null for plain-number entries. */
export function getReason(entry) {
  if (
    entry &&
    typeof entry === "object" &&
    typeof entry.reason === "string" &&
    entry.reason.length > 0
  ) {
    return entry.reason;
  }
  return null;
}

/** Paths still on the legacy plain-number shape (cap, no reason) — see #433. */
export function legacyNumberEntries(allowlist) {
  return Object.entries(allowlist ?? {})
    .filter(([, entry]) => typeof entry === "number")
    .map(([file]) => file)
    .sort();
}

/** Sum of every entry's cap, whichever shape it has. */
export function sumMaxes(allowlist) {
  let total = 0;
  for (const entry of Object.values(allowlist ?? {})) {
    const max = getMax(entry);
    if (max !== null) total += max;
  }
  return total;
}

/** Human name for a JSON value's top-level shape, for error messages. */
function shapeOf(value) {
  if (value === null) return "null";
  if (Array.isArray(value)) return "an array";
  return `a ${typeof value}`;
}

/**
 * Problems with the allowlist as loaded from disk (empty array == clean).
 *
 * The top level must be a JSON *object* mapping path -> cap. `[1,2,3]` and
 * `null` used to sail straight through this validator (arrays have numeric
 * keys, and null was coalesced to `{}`), so a corrupted file was reported as
 * clean instead of as malformed. Anything else is one problem, not an entry.
 */
export function validateAllowlist(allowlist) {
  const problems = [];
  if (allowlist === null || typeof allowlist !== "object" || Array.isArray(allowlist)) {
    problems.push(
      `top-level value must be a JSON object mapping path -> cap, got ${shapeOf(allowlist)}`,
    );
    return problems;
  }
  for (const [file, entry] of Object.entries(allowlist)) {
    const max = getMax(entry);
    if (max === null) {
      problems.push(
        `${file}: entry must be a positive integer or {"max": <int>, "reason": "<why> (#NNN)"} — got ${JSON.stringify(entry)}`,
      );
      continue;
    }
    if (entry && typeof entry === "object") {
      const reason = getReason(entry);
      if (!reason) {
        problems.push(`${file}: object entry is missing a "reason"`);
      } else if (!ISSUE_REF.test(reason)) {
        problems.push(
          `${file}: reason must reference an issue, e.g. "extraction blocked (#412)" — got "${reason}"`,
        );
      } else if (reasonProse(reason).length < MIN_REASON_PROSE) {
        problems.push(
          `${file}: reason needs at least ${MIN_REASON_PROSE} characters of explanation ` +
            `beyond its issue reference — got "${reason}"`,
        );
      }
    }
  }
  return problems;
}

/**
 * A reason with every issue reference and all whitespace stripped out. This is
 * the part that actually explains *why*; `"#999"` leaves nothing behind.
 */
export function reasonProse(reason) {
  if (typeof reason !== "string") return "";
  return reason.replace(/#\d+/g, "").replace(/\s+/g, "");
}

/**
 * True when a reason is prose *plus* an issue reference: it names an issue
 * (#123) and carries at least MIN_REASON_PROSE characters of explanation
 * besides. `--reason "#999"` is a pointer, not a reason, and is refused.
 */
export function isValidReason(reason) {
  return (
    typeof reason === "string" &&
    reason.trim().length > 0 &&
    ISSUE_REF.test(reason) &&
    reasonProse(reason).length >= MIN_REASON_PROSE
  );
}

// ---------------------------------------------------------------------------
// Checking
// ---------------------------------------------------------------------------

/**
 * Compare source files against the allowlist.
 * @returns {{path: string, kind: "unlisted"|"growth", lines: number,
 *            allowed: number|null, shortfall: number}[]}
 */
export function checkSourceFiles({
  allowlist,
  sourceFiles,
  maxLines = MAX_LINES,
}) {
  const failures = [];
  for (const { path: file, lines } of sourceFiles) {
    if (lines <= maxLines) continue;
    const allowed = getMax((allowlist ?? {})[file]);
    if (allowed === null) {
      failures.push({
        path: file,
        kind: "unlisted",
        lines,
        allowed: null,
        shortfall: lines - maxLines,
      });
    } else if (lines > allowed) {
      failures.push({
        path: file,
        kind: "growth",
        lines,
        allowed,
        shortfall: lines - allowed,
      });
    }
  }
  return failures;
}

export function formatFailure(failure) {
  const { path: file, kind, lines, allowed, shortfall } = failure;
  if (kind === "unlisted") {
    return (
      `  - ${file}: ${lines} lines — over the ${MAX_LINES}-line limit and not allowlisted ` +
      `(shortfall ${shortfall}). Split the file, or record a deliberate exception with ` +
      `--override ${file} --reason "<why> (#NNN)".`
    );
  }
  return (
    `  - ${file}: ${lines} lines, allowlisted at ${allowed} ` +
    `(ratchet violation, shortfall ${shortfall} — delete ${shortfall} lines, or record ` +
    `the growth: --override ${file} --reason "<why> (#NNN)").`
  );
}

/**
 * Allowlist entries whose file is now under the limit (or gone). They are not
 * errors — `--update` removes them — but they hold budget hostage until then.
 */
export function staleEntries({ allowlist, sourceFiles, maxLines = MAX_LINES }) {
  const counts = new Map(sourceFiles.map((f) => [f.path, f.lines]));
  const stale = [];
  for (const [file, entry] of Object.entries(allowlist ?? {})) {
    if (getMax(entry) === null) continue;
    const lines = counts.get(file);
    if (lines === undefined || lines <= maxLines) {
      stale.push({ path: file, max: getMax(entry), lines: lines ?? null });
    }
  }
  return stale;
}

// ---------------------------------------------------------------------------
// Budget
// ---------------------------------------------------------------------------

/** Largest allowlisted files — the usual suspects when the budget is blown. */
export function topContributors(
  allowlist,
  { count = 5, deltas = new Map() } = {},
) {
  return Object.entries(allowlist ?? {})
    .map(([file, entry]) => ({
      path: file,
      max: getMax(entry) ?? 0,
      delta: deltas.get(file) ?? 0,
    }))
    .sort((a, b) => b.max - a.max || (a.path < b.path ? -1 : 1))
    .slice(0, count);
}

export function budgetStatus({ allowlist, budget }) {
  const total = sumMaxes(allowlist);
  const maxTotal =
    budget && Number.isInteger(budget.max_total_lines)
      ? budget.max_total_lines
      : null;
  return {
    total,
    maxTotal,
    ok: maxTotal !== null && total <= maxTotal,
    overBy: maxTotal === null ? 0 : Math.max(0, total - maxTotal),
  };
}

export function formatBudgetFailure({ allowlist, status, deltas }) {
  const lines = [
    `File-length budget exceeded: allowlisted total ${fmtNum(status.total)} > ` +
      `max_total_lines ${fmtNum(status.maxTotal)} in ${BUDGET_REL_PATH} ` +
      `(over by ${fmtNum(status.overBy)}).`,
    "Largest allowlisted files:",
  ];
  for (const c of topContributors(allowlist, { deltas })) {
    const delta = c.delta ? ` (${signed(c.delta)})` : "";
    lines.push(`  - ${c.path}: ${fmtNum(c.max)} lines${delta}`);
  }
  lines.push(
    "Growth has to be paid for by shrinking something else: lower or remove another",
    "entry so the total fits. Raising the budget is a separate, deliberate act:",
    "",
    '  node scripts/check-file-length.mjs --raise-budget <n> --reason "<why> (#NNN)"',
  );
  return lines.join("\n");
}

// ---------------------------------------------------------------------------
// --update planning (one-way: lower or remove, never raise)
// ---------------------------------------------------------------------------

/**
 * Work out what --update would write. Pure: reads nothing, writes nothing.
 * @returns {{next: object, lowered: object[], unchanged: string[],
 *            removed: object[], refused: object[]}}
 */
export function planUpdate({ allowlist, sourceFiles, maxLines = MAX_LINES }) {
  const next = {};
  const lowered = [];
  const unchanged = [];
  const removed = [];
  const refused = [];

  for (const { path: file, lines } of [...sourceFiles].sort((a, b) =>
    a.path < b.path ? -1 : 1,
  )) {
    if (lines <= maxLines) continue;
    const entry = (allowlist ?? {})[file];
    const allowed = getMax(entry);
    if (allowed === null) {
      refused.push({
        path: file,
        kind: "new",
        lines,
        allowed: null,
        shortfall: lines - maxLines,
      });
      continue;
    }
    if (lines > allowed) {
      refused.push({
        path: file,
        kind: "raise",
        lines,
        allowed,
        shortfall: lines - allowed,
      });
      continue;
    }
    if (lines < allowed) {
      // Keep the entry shape (and any reason) — only the number moves.
      next[file] = typeof entry === "object" ? { ...entry, max: lines } : lines;
      lowered.push({ path: file, from: allowed, to: lines });
    } else {
      next[file] = entry;
      unchanged.push(file);
    }
  }

  // Anything left in the allowlist is either back under the limit or gone from
  // the source tree; both are removals, which the ratchet always allows.
  const counts = new Map(sourceFiles.map((f) => [f.path, f.lines]));
  const refusedPaths = new Set(refused.map((r) => r.path));
  for (const [file, entry] of Object.entries(allowlist ?? {})) {
    if (file in next) continue;
    if (refusedPaths.has(file)) continue; // refused entries are not removals
    const tracked = counts.has(file);
    const lines = counts.get(file) ?? 0;
    removed.push({
      path: file,
      from: getMax(entry) ?? 0,
      tracked,
      lines,
      to: tracked && lines <= maxLines ? lines : null,
    });
  }

  return { next: sortKeys(next), lowered, unchanged, removed, refused };
}

function sortKeys(obj) {
  const sorted = {};
  for (const key of Object.keys(obj).sort()) sorted[key] = obj[key];
  return sorted;
}

// ---------------------------------------------------------------------------
// Argument parsing
// ---------------------------------------------------------------------------

export function parseArgs(argv = []) {
  const opts = {
    mode: "check",
    path: null,
    reason: null,
    budget: null,
    errors: [],
  };
  const modes = [];
  const readValue = (i, name) => {
    const arg = argv[i];
    const eq = arg.indexOf("=");
    if (eq !== -1) {
      const value = arg.slice(eq + 1);
      if (value.length === 0) opts.errors.push(`${name} needs a value`);
      return { value, consumed: 0 };
    }
    const value = argv[i + 1];
    if (value === undefined || value.startsWith("--")) {
      opts.errors.push(`${name} needs a value`);
      return { value: null, consumed: 0 };
    }
    return { value, consumed: 1 };
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const name = arg.split("=")[0];
    if (name === "--update") {
      modes.push("update");
      opts.mode = "update";
    } else if (name === "--override") {
      modes.push("override");
      opts.mode = "override";
      const { value, consumed } = readValue(i, "--override");
      opts.path = value;
      i += consumed;
    } else if (name === "--raise-budget") {
      modes.push("raise-budget");
      opts.mode = "raise-budget";
      const { value, consumed } = readValue(i, "--raise-budget");
      opts.budget = value === null ? null : Number(value);
      if (
        value !== null &&
        (!Number.isInteger(opts.budget) || opts.budget <= 0)
      ) {
        opts.errors.push(
          `--raise-budget needs a positive integer, got "${value}"`,
        );
      }
      i += consumed;
    } else if (name === "--reason") {
      const { value, consumed } = readValue(i, "--reason");
      opts.reason = value;
      i += consumed;
    } else if (name === "--help" || name === "-h") {
      opts.mode = "help";
    } else {
      opts.errors.push(`unknown argument: ${arg}`);
    }
  }

  if (new Set(modes).size > 1) {
    opts.errors.push(
      `only one of --update / --override / --raise-budget per invocation (got ${modes.join(", ")})`,
    );
  }
  return opts;
}

export const USAGE = `Usage:
  node scripts/check-file-length.mjs                       # check (CI)
  node scripts/check-file-length.mjs --update               # lower/remove only
  node scripts/check-file-length.mjs --override <path> --reason "<why> (#NNN)"
  node scripts/check-file-length.mjs --raise-budget <n> --reason "<why> (#NNN)"

Policy: docs/policies/file-length.md`;

// ---------------------------------------------------------------------------
// Filesystem plumbing (injectable so tests never touch the real baseline)
// ---------------------------------------------------------------------------

export function countLines(filePath) {
  const text = fs.readFileSync(filePath, "utf8");
  // wc -l counts newline characters: a newline-terminated N-line file is N.
  return (text.match(/\n/g) || []).length;
}

/**
 * Extensions this ratchet counts lines in — mirrors the `git ls-files`
 * globs in `listTrackedSourceFiles` below. Wider than the function
 * checker's `SCANNED_EXT` (`.rs`/`.ts`/`.tsx` only, the languages it
 * parses) because line counting also covers `.js`/`.mjs`/`.cjs`/`.sh`/
 * `.ps1` sources; the extension gate exists so the predicate is correct
 * standalone, not only after the ls-files pre-filter (#996).
 */
const FILE_SCANNED_EXT = [
  ".rs",
  ".ts",
  ".tsx",
  ".js",
  ".mjs",
  ".cjs",
  ".sh",
  ".ps1",
];

/**
 * True when a tracked path is production source this ratchet measures.
 * Test companions come from the shared `isTestCompanion` in
 * check-function-length.mjs (#990, #996): `#[cfg(test)]` Rust companions
 * (`*_tests.rs`, `tests.rs`, `tests/` subdirectories) are test code, not
 * production files.
 */
export function isScannedSourceFile(f) {
  return (
    !isTestCompanion(f) &&
    !f.startsWith("deploy/") &&
    !f.startsWith("ui/public/vendor/") &&
    FILE_SCANNED_EXT.includes(path.extname(f))
  );
}

export function listTrackedSourceFiles(cwd = process.cwd()) {
  const out = execFileSync(
    "git",
    [
      "ls-files",
      "*.rs", "*.ts", "*.tsx", "*.js", "*.mjs", "*.cjs", "*.sh", "*.ps1",
      "**/*.rs", "**/*.ts", "**/*.tsx", "**/*.js", "**/*.mjs", "**/*.cjs",
      "**/*.sh", "**/*.ps1",
    ],
    { encoding: "utf8", cwd },
  );
  return [
    ...new Set(
      out
        .split(/\r?\n/)
        .map((f) => f.trim())
        .filter(Boolean)
        .filter(isScannedSourceFile),
    ),
  ];
}

/** @returns {{path: string, lines: number}[]} sorted by path */
export function loadSourceFiles(cwd = process.cwd()) {
  return listTrackedSourceFiles(cwd)
    .map((file) => {
      const abs = path.resolve(cwd, file);
      return { path: file, lines: fs.existsSync(abs) ? countLines(abs) : 0 };
    })
    .sort((a, b) => (a.path < b.path ? -1 : 1));
}

export function readJson(filePath, fallback) {
  if (!fs.existsSync(filePath)) return fallback;
  return JSON.parse(fs.readFileSync(filePath, "utf8"));
}

export function serialiseAllowlist(allowlist) {
  return JSON.stringify(sortKeys(allowlist), null, 2) + "\n";
}

export function serialiseBudget(budget) {
  return JSON.stringify(budget, null, 2) + "\n";
}

/**
 * The budget document after a raise, with the reason kept as `raised_reason`
 * next to the number it raised (the old shape — max_total_lines + note — is
 * preserved). Returns null when the reason is not a recordable string, which the
 * caller must treat as "refuse to write": a raised ceiling whose provenance
 * cannot be stored is exactly the silent growth the budget exists to stop.
 */
export function buildRaisedBudget(budget, maxTotalLines, reason) {
  if (typeof reason !== "string" || reasonProse(reason).length < MIN_REASON_PROSE) {
    return null;
  }
  if (!ISSUE_REF.test(reason)) return null;
  const next = { max_total_lines: maxTotalLines };
  if (budget && budget.note !== undefined) next.note = budget.note;
  next.raised_reason = reason;
  return next;
}

function normaliseRepoPath(cwd, candidate) {
  const abs = path.resolve(cwd, candidate);
  return path.relative(cwd, abs).split(path.sep).join("/");
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/**
 * Run the ratchet. Returns {exitCode, stdout, stderr} instead of exiting so
 * tests can drive the whole CLI against temp copies of the baseline files.
 */
export function runCli(argv = [], options = {}) {
  const cwd = options.cwd ?? process.cwd();
  const allowlistPath =
    options.allowlistPath ?? path.resolve(cwd, ALLOWLIST_REL_PATH);
  const budgetPath = options.budgetPath ?? path.resolve(cwd, BUDGET_REL_PATH);
  const sourceFilesFn = options.loadSourceFiles ?? (() => loadSourceFiles(cwd));
  const allowlistLabel = path.relative(cwd, allowlistPath) || allowlistPath;
  const stdout = [];
  const stderr = [];
  const finish = (exitCode) => ({
    exitCode,
    stdout: stdout.join("\n"),
    stderr: stderr.join("\n"),
  });
  const fail = (lines) => {
    for (const line of lines) stderr.push(line);
    return finish(1);
  };
  const refuse = (lines) => {
    for (const line of lines) stderr.push(line);
    return finish(2);
  };

  const opts = parseArgs(argv);
  if (opts.mode === "help") {
    stdout.push(USAGE);
    return finish(0);
  }
  if (opts.errors.length > 0) {
    return refuse([...opts.errors.map((e) => `error: ${e}`), "", USAGE]);
  }

  // A broken baseline is a policy violation when checking and a hard stop when
  // about to write; either way CI fails, the exit code just says which.
  const badBaseline = (lines) =>
    opts.mode === "check" ? fail(lines) : refuse(lines);

  const allowlist = readJson(allowlistPath, {});
  const budget = readJson(budgetPath, null);
  const problems = validateAllowlist(allowlist);
  if (problems.length > 0) {
    // Fatal in EVERY mode. In check mode this is a policy violation (exit 1)
    // so a corrupted allowlist can never hand back a green CI run; before a
    // write it is a refusal (exit 2) because nothing may be written from it.
    return badBaseline([
      `${allowlistLabel} is malformed — ${
        opts.mode === "check"
          ? "the baseline cannot be trusted until it is fixed"
          : "fix it by hand before running any write mode"
      }:`,
      ...problems.map((p) => `  - ${p}`),
      "",
      "Caps must be positive integers, reasons must be prose plus an issue",
      "reference, and the top level must be one JSON object.",
    ]);
  }
  if (!budget || !Number.isInteger(budget.max_total_lines)) {
    return badBaseline([
      `${BUDGET_REL_PATH} is missing or has no integer "max_total_lines".`,
      `It must look like { "max_total_lines": <n>, "note": "<one line>" }`,
      `(plus "raised_reason" once --raise-budget has touched it).`,
    ]);
  }

  // --raise-budget never looks at source files; it is about the ceiling only.
  if (opts.mode === "raise-budget") {
    if (!isValidReason(opts.reason)) {
      return refuse([
        '--raise-budget requires --reason "<why> (#NNN)" — raising the shared',
        "line budget needs prose that names an issue, not just a ref:",
        `at least ${MIN_REASON_PROSE} characters of explanation besides #NNN.`,
        "",
        USAGE,
      ]);
    }
    const current = budget.max_total_lines;
    if (opts.budget <= current) {
      return refuse([
        `--raise-budget can only increase the budget (current: ${fmtNum(current)}, requested: ${fmtNum(opts.budget)}).`,
        "Lowering it is welcome and needs no ceremony: edit",
        `${BUDGET_REL_PATH} directly and let CI confirm the allowlist still fits.`,
      ]);
    }
    const total = sumMaxes(allowlist);
    if (total > opts.budget) {
      return refuse([
        `Refusing to set max_total_lines to ${fmtNum(opts.budget)}: the allowlist already`,
        `sums to ${fmtNum(total)} lines. The budget must not be below the current baseline.`,
      ]);
    }
    // The reason used to live only on stderr, so the provenance of a raised
    // ceiling evaporated with the terminal. Record it in the budget file itself;
    // if it cannot be recorded, refuse to raise at all.
    const nextBudget = buildRaisedBudget(budget, opts.budget, opts.reason);
    const serialised = nextBudget === null ? null : serialiseBudget(nextBudget);
    if (
      serialised === null ||
      JSON.parse(serialised).raised_reason !== opts.reason
    ) {
      return refuse([
        `Refusing to raise the budget: the reason cannot be recorded in ${BUDGET_REL_PATH}.`,
        "A raised ceiling without durable provenance is just a bigger number.",
      ]);
    }
    fs.writeFileSync(budgetPath, serialised);
    stderr.push(
      "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!",
      "!! WARNING: the global file-length budget was RAISED.",
      `!!   ${fmtNum(current)} -> ${fmtNum(opts.budget)} lines (+${fmtNum(opts.budget - current)})`,
      `!!   reason: ${opts.reason}`,
      `!!   (recorded as "raised_reason" in ${BUDGET_REL_PATH})`,
      "!! Quote that reason in the commit message and the PR body. Growth is",
      "!! cheaper than shrinking for everyone after you.",
      "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!",
    );
    stdout.push(
      `Raised ${BUDGET_REL_PATH}: ${fmtNum(current)} -> ${fmtNum(opts.budget)} (reason: ${opts.reason}).`,
    );
    return finish(0);
  }

  const sourceFiles = sourceFilesFn();
  const byPath = new Map(sourceFiles.map((f) => [f.path, f.lines]));

  if (opts.mode === "update") {
    const plan = planUpdate({ allowlist, sourceFiles, maxLines: MAX_LINES });
    if (plan.refused.length > 0) {
      return fail([
        `File-length ratchet: --update refused to grow ${allowlistLabel}.`,
        "Nothing was written — the allowlist is unchanged.",
        ...plan.refused.map((r) =>
          r.kind === "new"
            ? `  - ${r.path}: ${r.lines} lines (new over-limit file, would need a new entry)`
            : `  - ${r.path}: ${r.lines} lines, allowlisted at ${r.allowed} (would raise by ${r.shortfall})`,
        ),
        "",
        "--update only lowers an entry or removes it. Growth is a decision that",
        "must be justified in the baseline:",
        "",
        '  node scripts/check-file-length.mjs --override <path> --reason "<why> (#NNN)"',
        "",
        "...or shrink the file back to its allowlisted size. Either way growth has",
        `to fit inside the global budget (${BUDGET_REL_PATH}).`,
      ]);
    }

    const before = sumMaxes(allowlist);
    const status = budgetStatus({ allowlist: plan.next, budget });
    if (!status.ok) {
      const deltas = new Map([
        ...plan.lowered.map((l) => [l.path, l.to - l.from]),
        ...plan.removed.map((r) => [r.path, -r.from]),
      ]);
      return fail([
        `File-length ratchet: --update refused to write ${allowlistLabel}.`,
        "Nothing was written.",
        "",
        formatBudgetFailure({ allowlist: plan.next, status, deltas }),
      ]);
    }

    const text = serialiseAllowlist(plan.next);
    const previous = fs.existsSync(allowlistPath)
      ? fs.readFileSync(allowlistPath, "utf8")
      : null;
    const changed = previous !== text;
    if (changed) fs.writeFileSync(allowlistPath, text);

    const entries = Object.keys(plan.next).length;
    const summary =
      `--update: ${entries} entries (${plan.lowered.length} lowered, ` +
      `${plan.removed.length} removed, ${plan.unchanged.length} unchanged); ` +
      `allowlisted total ${fmtNum(before)} -> ${fmtNum(status.total)} / ${fmtNum(status.maxTotal)} budget lines.`;
    stdout.push(
      changed
        ? `Updated ${allowlistLabel}. ${summary}`
        : `No changes. ${summary}`,
    );
    for (const l of plan.lowered)
      stdout.push(`  lowered ${l.path}: ${l.from} -> ${l.to}`);
    for (const r of plan.removed) {
      stdout.push(
        `  removed ${r.path}: was ${r.from}` +
          (r.tracked
            ? ` (now ${r.lines} lines, under ${MAX_LINES})`
            : " (file no longer tracked)"),
      );
    }
    return finish(0);
  }

  if (opts.mode === "override") {
    if (!opts.path) {
      return refuse(["--override needs a path.", "", USAGE]);
    }
    if (!isValidReason(opts.reason)) {
      return refuse([
        '--override requires --reason "<why> (#NNN)".',
        "An exception without a reason (and an issue) is just a raised ratchet:",
        `name the issue AND write at least ${MIN_REASON_PROSE} characters of why.`,
        "",
        USAGE,
      ]);
    }
    const file = normaliseRepoPath(cwd, opts.path);
    if (!byPath.has(file)) {
      return refuse([
        `--override refused: ${file} is not a tracked production source file`,
        "(tracked production source, excluding *.test.*, *_tests.rs / tests.rs companions, and kervan-core/tests/).",
      ]);
    }
    const lines = byPath.get(file);
    if (lines <= MAX_LINES) {
      return refuse([
        `--override refused: ${file} is ${lines} lines, at or under the ${MAX_LINES}-line limit.`,
        "No exception is needed — there is nothing to raise.",
      ]);
    }
    const previousMax = getMax(allowlist[file]);
    const entry = { max: lines, reason: opts.reason };
    const next = sortKeys({ ...allowlist, [file]: entry });
    const status = budgetStatus({ allowlist: next, budget });
    if (!status.ok) {
      const delta = previousMax === null ? lines : lines - previousMax;
      return refuse([
        `--override refused: it would push the allowlisted total over the budget.`,
        "Nothing was written.",
        "",
        formatBudgetFailure({
          allowlist: next,
          status,
          deltas: new Map([[file, delta]]),
        }),
      ]);
    }
    fs.writeFileSync(allowlistPath, serialiseAllowlist(next));
    const before = sumMaxes(allowlist);
    const grown = lines - (previousMax ?? 0);
    stdout.push(
      `${file}: ${previousMax === null ? "unlisted" : previousMax} -> ${lines} lines ` +
        `(${previousMax === null ? "new entry" : signed(grown)}); reason: ${opts.reason}`,
    );
    stdout.push(
      `allowlisted total ${fmtNum(before)} -> ${fmtNum(status.total)} / ${fmtNum(status.maxTotal)} budget lines ` +
        `(${status.maxTotal - status.total} lines of headroom left).`,
    );
    stdout.push(`Recorded the exception in ${allowlistLabel}`);
    return finish(0);
  }

  // default: check
  const failures = checkSourceFiles({
    allowlist,
    sourceFiles,
    maxLines: MAX_LINES,
  });
  const status = budgetStatus({ allowlist, budget });
  if (failures.length > 0 || !status.ok) {
    const lines = [];
    if (failures.length > 0) {
      lines.push("File-length check failed:");
      for (const f of failures) lines.push(formatFailure(f));
      lines.push("", "Policy and the escape hatches: docs/policies/file-length.md");
    }
    if (!status.ok) {
      if (lines.length > 0) lines.push("");
      lines.push(formatBudgetFailure({ allowlist, status }));
    }
    return fail(lines);
  }

  stdout.push(
    `File-length check passed (${sourceFiles.length} production files checked, ` +
      `${Object.keys(allowlist).length} allowlisted, ` +
      `${fmtNum(status.total)} / ${fmtNum(status.maxTotal)} budget lines).`,
  );
  const legacy = legacyNumberEntries(allowlist);
  if (legacy.length > 0)
    stdout.push(
      `note: ${legacy.length} allowlist ${legacy.length === 1 ? "entry is" : "entries are"} still ` +
        `on the legacy plain-number shape — no reason recorded (docs/policies/file-length.md).`,
    );
  const stale = staleEntries({ allowlist, sourceFiles, maxLines: MAX_LINES });
  if (stale.length > 0) {
    // A stale entry can only ever free lines; a negative cap would print
    // "free -1,000 budget lines", so clamp rather than trust the number.
    const freed = stale.reduce((sum, s) => sum + Math.max(0, s.max ?? 0), 0);
    stdout.push(
      `note: ${stale.length} allowlist ${stale.length === 1 ? "entry is" : "entries are"} stale ` +
        `(file under ${MAX_LINES} lines or no longer tracked) — run --update to free ` +
        `${fmtNum(freed)} budget lines.`,
    );
  }
  return finish(0);
}

const invokedDirectly =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (invokedDirectly) {
  const argv = process.argv.slice(2);
  const fileResult = runCli(argv);
  if (fileResult.stdout) process.stdout.write(fileResult.stdout + "\n");
  if (fileResult.stderr) process.stderr.write(fileResult.stderr + "\n");
  // One check command enforces both budgets (#608). The function check always
  // runs in check mode here; write modes belong to its own entrypoint.
  const fnResult = runFunctionCli([]);
  if (fnResult.stdout) process.stdout.write(fnResult.stdout + "\n");
  if (fnResult.stderr) process.stderr.write(fnResult.stderr + "\n");
  process.exit(fileResult.exitCode || fnResult.exitCode);
}
