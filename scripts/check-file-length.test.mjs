// Self-tests for the file-length ratchet — `node --test scripts/check-file-length.test.mjs`
//
// Every test drives the real CLI logic through `runCli` with an injectable
// allowlist path, budget path and file lister, so the repo's checked-in
// baseline is never read for line counts and never written to.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

import {
  MAX_LINES,
  budgetStatus,
  checkSourceFiles,
  countLines,
  getMax,
  getReason,
  parseArgs,
  planUpdate,
  runCli,
  sumMaxes,
  validateAllowlist,
} from "./check-file-length.mjs";

const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const tmpDirs = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

/**
 * Temp workspace holding a copy of the allowlist/budget plus a fixture file
 * listing. `invoke()` runs the CLI against them.
 */
function setup({ allowlist = {}, budget = 1_000_000, files = [] } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-fllen-"));
  tmpDirs.push(dir);
  const allowlistPath = path.join(dir, "file-length-allowlist.json");
  const budgetPath = path.join(dir, "file-length-budget.json");
  fs.writeFileSync(allowlistPath, JSON.stringify(allowlist, null, 2) + "\n");
  fs.writeFileSync(
    budgetPath,
    JSON.stringify(
      { max_total_lines: budget, note: "fixture budget" },
      null,
      2,
    ) + "\n",
  );
  const read = (p) => fs.readFileSync(p, "utf8");
  return {
    dir,
    allowlistPath,
    budgetPath,
    files,
    invoke: (argv) =>
      runCli(argv, {
        cwd: dir,
        allowlistPath,
        budgetPath,
        loadSourceFiles: () => files,
      }),
    allowlistText: () => read(allowlistPath),
    allowlist: () => JSON.parse(read(allowlistPath)),
    budget: () => JSON.parse(read(budgetPath)),
  };
}

const over = (name, delta = 50) => ({ path: name, lines: MAX_LINES + delta });
const under = (name) => ({ path: name, lines: MAX_LINES - 10 });

describe("allowlist entry shapes", () => {
  test("sums plain numbers and {max,reason} objects through one accessor", () => {
    const allowlist = {
      "a.ts": 400,
      "b.ts": { max: 500, reason: "split blocked by #412" },
      "c.ts": 320,
    };
    assert.equal(getMax(allowlist["a.ts"]), 400);
    assert.equal(getMax(allowlist["b.ts"]), 500);
    assert.equal(getReason(allowlist["b.ts"]), "split blocked by #412");
    assert.equal(getReason(allowlist["a.ts"]), null);
    assert.equal(sumMaxes(allowlist), 1220);
  });

  test("legacy plain-number entries keep passing the check", () => {
    const files = [{ path: "legacy.ts", lines: 400 }];
    const failures = checkSourceFiles({
      allowlist: { "legacy.ts": 400 },
      sourceFiles: files,
    });
    assert.deepEqual(failures, []);
  });

  test("malformed entries are reported, not silently ignored", () => {
    const problems = validateAllowlist({
      "no-max.ts": { reason: "missing max (#1)" },
      "no-reason.ts": { max: 320 },
      "no-issue.ts": { max: 320, reason: "because I felt like it" },
      "str.ts": "320",
    });
    assert.equal(problems.length, 4);
    assert.match(
      problems.join("\n"),
      /missing max|missing a "reason"|must reference an issue/,
    );
  });
});

describe("check mode", () => {
  test("reports growth with the exact shortfall", () => {
    const status = setup({
      allowlist: { "big.ts": 350 },
      files: [{ path: "big.ts", lines: 368 }],
    });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /big\.ts: 368 lines, allowlisted at 350/);
    assert.match(result.stderr, /shortfall 18/);
    assert.match(result.stderr, /docs\/FILE-LENGTH\.md/);
  });

  test("reports a new over-limit file as unlisted", () => {
    const status = setup({ allowlist: {}, files: [over("fresh.ts", 12)] });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /fresh\.ts: 312 lines .*not allowlisted/);
  });

  test("passes and prints the allowlist/budget totals", () => {
    const status = setup({
      allowlist: {
        "big.ts": 400,
        "bigger.ts": { max: 500, reason: "extraction pending (#77)" },
      },
      budget: 900,
      files: [
        { path: "big.ts", lines: 400 },
        { path: "bigger.ts", lines: 480 },
        under("small.ts"),
      ],
    });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.match(result.stdout, /2 allowlisted/);
    assert.match(result.stdout, /900 \/ 900 budget lines/);
  });

  test("fails when the allowlist total exceeds the budget, naming contributors", () => {
    const status = setup({
      allowlist: { "a.ts": 600, "b.ts": 900 },
      budget: 1200,
      files: [
        { path: "a.ts", lines: 600 },
        { path: "b.ts", lines: 900 },
      ],
    });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /budget exceeded/);
    assert.match(result.stderr, /over by 300/);
    assert.match(result.stderr, /Largest allowlisted files:/);
    assert.match(result.stderr, /b\.ts: 900 lines/);
    assert.match(result.stderr, /--raise-budget/);
  });

  test("notes stale entries without failing", () => {
    const status = setup({
      allowlist: { "shrunk.ts": 400, "gone.ts": 350 },
      budget: 10_000,
      files: [{ path: "shrunk.ts", lines: 299 }],
    });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.match(result.stdout, /2 allowlist entries are stale/);
    assert.match(result.stdout, /free 750 budget lines/);
  });

  test("fails when the budget file is missing", () => {
    const status = setup({
      allowlist: { "a.ts": 400 },
      files: [{ path: "a.ts", lines: 400 }],
    });
    fs.rmSync(status.budgetPath);
    const result = status.invoke([]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /missing or has no integer "max_total_lines"/);
  });

  test("flags an override whose reason lost its issue reference", () => {
    const status = setup({
      allowlist: { "a.ts": { max: 400, reason: "legacy growth, no issue" } },
      files: [{ path: "a.ts", lines: 400 }],
    });
    const result = status.invoke([]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /a\.ts: reason must reference an issue/);
  });
});

describe("--update is one-way", () => {
  test("refuses to raise an entry and leaves the file byte-identical", () => {
    const status = setup({
      allowlist: { "big.rs": 380 },
      files: [{ path: "big.rs", lines: 412 }],
    });
    const before = status.allowlistText();
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /refused to grow/);
    assert.match(
      result.stderr,
      /big\.rs: 412 lines, allowlisted at 380 \(would raise by 32\)/,
    );
    assert.match(result.stderr, /--override/);
    assert.equal(
      status.allowlistText(),
      before,
      "allowlist must not be rewritten",
    );
  });

  test("refuses a brand-new over-limit file", () => {
    const status = setup({ allowlist: {}, files: [over("new/module.ts", 40)] });
    const before = status.allowlistText();
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /new over-limit file/);
    assert.equal(status.allowlistText(), before);
  });

  test("one refusal aborts the whole update (no partial write)", () => {
    const status = setup({
      allowlist: { "lower.ts": 500, "grow.ts": 400 },
      files: [
        { path: "lower.ts", lines: 420 },
        { path: "grow.ts", lines: 401 },
      ],
    });
    const before = status.allowlistText();
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 1);
    assert.equal(
      status.allowlistText(),
      before,
      "the lowering must not be written either",
    );
  });

  test("lowers an entry to the current size", () => {
    const status = setup({
      allowlist: { "big.ts": 500 },
      files: [{ path: "big.ts", lines: 420 }],
    });
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.equal(status.allowlist()["big.ts"], 420);
    assert.match(result.stdout, /lowered big\.ts: 500 -> 420/);
  });

  test("keeps the reason when lowering an object entry", () => {
    const status = setup({
      allowlist: { "big.ts": { max: 500, reason: "split blocked by #412" } },
      files: [{ path: "big.ts", lines: 420 }],
    });
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.deepEqual(status.allowlist()["big.ts"], {
      max: 420,
      reason: "split blocked by #412",
    });
  });

  test("removes an entry once the file is back under the limit", () => {
    const status = setup({
      allowlist: { "shrunk.ts": 400, "still.ts": 400 },
      files: [
        { path: "shrunk.ts", lines: 299 },
        { path: "still.ts", lines: 400 },
      ],
    });
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.deepEqual(Object.keys(status.allowlist()), ["still.ts"]);
    assert.match(result.stdout, /removed shrunk\.ts: was 400 \(now 299 lines/);
  });

  test("removes an entry whose file is no longer tracked", () => {
    const status = setup({
      allowlist: { "deleted.ts": 400, "kept.ts": 400 },
      files: [{ path: "kept.ts", lines: 400 }],
    });
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.deepEqual(Object.keys(status.allowlist()), ["kept.ts"]);
    assert.match(
      result.stdout,
      /removed deleted\.ts: was 400 \(file no longer tracked\)/,
    );
  });

  test("is a no-op when the baseline already matches the tree", () => {
    const status = setup({
      allowlist: { "a.ts": 400, "b.ts": { max: 500, reason: "blocked (#9)" } },
      files: [
        { path: "a.ts", lines: 400 },
        { path: "b.ts", lines: 500 },
      ],
    });
    const before = status.allowlistText();
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.match(result.stdout, /No changes/);
    assert.equal(status.allowlistText(), before);
  });

  test("refuses to write a baseline above the global budget", () => {
    const status = setup({
      allowlist: { "big.ts": 1490 },
      budget: 1000,
      files: [{ path: "big.ts", lines: 1490 }],
    });
    const before = status.allowlistText();
    const result = status.invoke(["--update"]);
    assert.equal(result.exitCode, 1);
    assert.match(result.stderr, /budget exceeded/);
    assert.match(result.stderr, /Nothing was written/);
    assert.equal(status.allowlistText(), before);
  });

  test("paying for nothing: a lowering that still overruns the budget is refused", () => {
    const status = setup({
      allowlist: { "a.ts": 900 },
      budget: 800,
      files: [{ path: "a.ts", lines: 850 }],
    });
    const before = status.allowlistText();
    assert.equal(status.invoke(["--update"]).exitCode, 1);
    assert.equal(status.allowlistText(), before);
  });
});

describe("--override", () => {
  test("refuses without a reason and writes nothing", () => {
    const status = setup({ allowlist: {}, files: [over("big.ts")] });
    const before = status.allowlistText();
    const result = status.invoke(["--override", "big.ts"]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /requires --reason/);
    assert.equal(status.allowlistText(), before);
  });

  test("refuses a reason that does not name an issue", () => {
    const status = setup({ allowlist: {}, files: [over("big.ts")] });
    const before = status.allowlistText();
    const result = status.invoke([
      "--override",
      "big.ts",
      "--reason",
      "needed it",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /requires --reason/);
    assert.equal(status.allowlistText(), before);
  });

  test("accepts a reason naming an issue and stores an object entry", () => {
    const status = setup({ allowlist: {}, files: [over("big.ts", 120)] });
    const result = status.invoke([
      "--override",
      "big.ts",
      "--reason",
      "extraction blocked (#123)",
    ]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.deepEqual(status.allowlist()["big.ts"], {
      max: 420,
      reason: "extraction blocked (#123)",
    });
    assert.match(result.stdout, /big\.ts: unlisted -> 420 lines/);
    assert.match(
      result.stdout,
      /allowlisted total 0 -> 420 \/ 1,000,000 budget lines/,
    );
  });

  test("raises an existing entry and reports old -> new", () => {
    const status = setup({
      allowlist: { "big.ts": 400 },
      files: [{ path: "big.ts", lines: 430 }],
    });
    const result = status.invoke([
      "--override",
      "big.ts",
      "--reason",
      "grew with metrics (#500)",
    ]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.deepEqual(status.allowlist()["big.ts"], {
      max: 430,
      reason: "grew with metrics (#500)",
    });
    assert.match(result.stdout, /big\.ts: 400 -> 430 lines \(\+30\)/);
  });

  test("refuses a path that is not tracked", () => {
    const status = setup({ allowlist: {}, files: [over("big.ts")] });
    const result = status.invoke([
      "--override",
      "nope.ts",
      "--reason",
      "why (#1)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /not a tracked production source file/);
    assert.deepEqual(status.allowlist(), {});
  });

  test("refuses a file that is not over the limit", () => {
    const status = setup({ allowlist: {}, files: [under("small.ts")] });
    const result = status.invoke([
      "--override",
      "small.ts",
      "--reason",
      "why (#1)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /at or under the 300-line limit/);
  });

  test("refuses when the growth would break the budget", () => {
    const status = setup({
      allowlist: { "a.ts": 600 },
      budget: 1000,
      files: [
        { path: "a.ts", lines: 600 },
        { path: "b.ts", lines: 700 },
      ],
    });
    const before = status.allowlistText();
    const result = status.invoke([
      "--override",
      "b.ts",
      "--reason",
      "big file (#77)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(
      result.stderr,
      /would push the allowlisted total over the budget/,
    );
    assert.equal(status.allowlistText(), before);
  });
});

describe("--raise-budget", () => {
  test("refuses without a reason", () => {
    const status = setup({ allowlist: {}, budget: 1000 });
    const result = status.invoke(["--raise-budget", "2000"]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /requires --reason/);
    assert.equal(status.budget().max_total_lines, 1000);
  });

  test("refuses a reason that does not name an issue", () => {
    const status = setup({ allowlist: {}, budget: 1000 });
    const result = status.invoke([
      "--raise-budget",
      "2000",
      "--reason",
      "we need it",
    ]);
    assert.equal(result.exitCode, 2);
    assert.equal(status.budget().max_total_lines, 1000);
  });

  test("refuses a budget below the current baseline", () => {
    // A stale budget that the allowlist already outgrew: any value that stays
    // below the baseline total is rejected even though it is an increase.
    const status = setup({ allowlist: { "a.ts": 1500 }, budget: 1000 });
    const result = status.invoke([
      "--raise-budget",
      "1200",
      "--reason",
      "climb (#12)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /below the current baseline/);
    assert.equal(status.budget().max_total_lines, 1000);
  });

  test("refuses to lower (that needs no ceremony, but not this flag)", () => {
    const status = setup({ allowlist: {}, budget: 1000 });
    const result = status.invoke([
      "--raise-budget",
      "1000",
      "--reason",
      "same (#12)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(result.stderr, /can only increase/);
  });

  test("raises the budget loudly and keeps the note", () => {
    const status = setup({ allowlist: { "a.ts": 900 }, budget: 1000 });
    const result = status.invoke([
      "--raise-budget",
      "2500",
      "--reason",
      "team grew (#999)",
    ]);
    assert.equal(result.exitCode, 0, result.stderr);
    assert.equal(status.budget().max_total_lines, 2500);
    assert.equal(status.budget().note, "fixture budget");
    assert.match(result.stderr, /WARNING/);
    assert.match(result.stderr, /1,000 -> 2,500/);
    assert.match(result.stderr, /team grew \(#999\)/);
  });

  test("is not reachable from --update", () => {
    const status = setup({ allowlist: {}, budget: 1000 });
    const result = status.invoke([
      "--update",
      "--raise-budget",
      "2500",
      "--reason",
      "x (#1)",
    ]);
    assert.equal(result.exitCode, 2);
    assert.match(
      result.stderr,
      /only one of --update \/ --override \/ --raise-budget/,
    );
    assert.equal(status.budget().max_total_lines, 1000);
  });
});

describe("argument parsing", () => {
  test("accepts --flag=value form and rejects unknown flags", () => {
    assert.equal(
      parseArgs(["--override=src/big.ts", "--reason=blocked (#7)"]).path,
      "src/big.ts",
    );
    assert.equal(parseArgs(["--reason=blocked (#7)"]).reason, "blocked (#7)");
    assert.equal(parseArgs(["--nonsense"]).errors.length, 1);
    assert.equal(parseArgs(["--update"]).mode, "update");
    assert.equal(parseArgs([]).mode, "check");
  });
});

describe("planning helpers", () => {
  test("planUpdate never raises and classifies every entry", () => {
    const plan = planUpdate({
      allowlist: { "lower.ts": 500, "grow.ts": 400, "gone.ts": 350 },
      sourceFiles: [
        { path: "lower.ts", lines: 410 },
        { path: "grow.ts", lines: 405 },
        { path: "fresh.ts", lines: 320 },
        under("small.ts"),
      ],
    });
    assert.deepEqual(
      plan.lowered.map((l) => [l.path, l.from, l.to]),
      [["lower.ts", 500, 410]],
    );
    assert.deepEqual(
      plan.refused.map((r) => [r.path, r.kind]),
      [
        ["fresh.ts", "new"],
        ["grow.ts", "raise"],
      ],
    );
    assert.deepEqual(
      plan.removed.map((r) => r.path),
      ["gone.ts"],
    );
    assert.deepEqual(plan.next, { "lower.ts": 410 });
  });

  test("budgetStatus handles both entry shapes", () => {
    const status = budgetStatus({
      allowlist: { "a.ts": 100, "b.ts": { max: 250, reason: "x (#1)" } },
      budget: { max_total_lines: 400 },
    });
    assert.equal(status.total, 350);
    assert.equal(status.overBy, 0);
    assert.equal(status.ok, true);
  });

  test("countLines counts a trailing newline the way the ratchet always has", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-fllen-count-"));
    tmpDirs.push(dir);
    const file = path.join(dir, "sample.ts");
    fs.writeFileSync(file, "a\nb\nc\n");
    assert.equal(countLines(file), 4);
    fs.writeFileSync(file, "");
    assert.equal(countLines(file), 0);
  });
});

describe("shipped baseline", () => {
  test("the checked-in allowlist is well-formed and fits the checked-in budget", () => {
    const allowlist = JSON.parse(
      fs.readFileSync(
        path.join(REAL_ROOT, "scripts/file-length-allowlist.json"),
        "utf8",
      ),
    );
    const budget = JSON.parse(
      fs.readFileSync(
        path.join(REAL_ROOT, "scripts/file-length-budget.json"),
        "utf8",
      ),
    );
    assert.deepEqual(validateAllowlist(allowlist), []);
    assert.ok(Number.isInteger(budget.max_total_lines));
    assert.equal(typeof budget.note, "string");
    assert.ok(
      sumMaxes(allowlist) <= budget.max_total_lines,
      `allowlist total ${sumMaxes(allowlist)} exceeds budget ${budget.max_total_lines}`,
    );
  });
});
