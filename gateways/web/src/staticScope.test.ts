import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join, relative, resolve, sep } from "node:path";

// The hand-written browser bundle is a classic script, and nothing else in this
// repo can see inside it: `tsc` skips plain JS, and `scripts/check-static-js.mjs`
// only PARSES each file (`new Function(src)`). A parse pass is blind to scope, so
// `#734` shipped a `const` declared inside an `if` and read after it — a
// `ReferenceError` on every reconnect — while the syntax check, the typecheck and
// a suite of source-text assertions all reported green. `no-undef` is the rule
// that names it, and this file is the test that keeps that rule wired.

const here = dirname(fileURLToPath(import.meta.url));
const webRoot = resolve(here, "..");
const repoRoot = resolve(webRoot, "../..");

const clientFiles = readdirSync(join(webRoot, "public"))
  .filter((f) => f.endsWith(".js"))
  .map((f) => "public/" + f)
  .sort();

/**
 * ESLint reports absolute paths carrying the platform separator, and
 * `clientFiles` is written POSIX-style (`public/a11y.js`). A Windows run
 * compared `public\a11y.js` against that set, matched nothing, and failed a
 * bundle that lints clean — a false red that said nothing about the rule.
 */
const posixRelative = (p: string) => relative(webRoot, p).split(sep).join("/");

describe("static client scope gate (#734)", () => {
  test("every hand-written client file is in the linted set", () => {
    // Named, not pattern-matched from the filesystem: a new bundle gains lint
    // coverage by being written down here, which is the point where someone reads
    // the reason it exists.
    assert.deepEqual(clientFiles, [
      "public/a11y.js",
      "public/app.js",
      "public/attachments.js",
      "public/closeCodes.js",
      "public/diffPanel.js",
      "public/entryAuth.js",
      "public/graphVisualizer.js",
      "public/livePanel.js",
      "public/mailboxPanel.js",
      "public/moduleGuard.js",
      "public/panels.js",
      "public/projectsPanel.js",
      "public/projectsTrust.js",
      "public/reconnect.js",
      "public/reconnectControl.js",
      "public/rpcErrorGuard.js",
      "public/slashCommands.js",
      "public/slashMenu.js",
      "public/smartui.js",
      "public/stream-ux.js",
      "public/tabHistory.js",
      "public/tabStore.js",
      "public/themes.js",
      "public/toolCards.js",
      "public/turnState.js",
      "public/vendor-loader.js",
    ]);
  });

  test("the config declares no-undef for the client glob, and skips vendor", () => {
    const cfg = readFileSync(join(repoRoot, "eslint.config.js"), "utf-8");
    // The block, not the whole file: `no-undef` anywhere else would not cover
    // `public/`, and a `files:` glob that stopped matching would leave the rule
    // enabled and unapplied.
    const at = cfg.indexOf('files: ["gateways/web/public/**/*.js"]');
    assert.ok(at > 0, "the client block exists");
    const ruleAt = cfg.indexOf('"no-undef": "error"', at);
    assert.ok(ruleAt > at, "the rule is declared after the block opens");
    // No top-level block close in between: a `no-undef` sitting in the NEXT block
    // would leave `public/` unlinted while this search still found it.
    const between = cfg.slice(at, ruleAt);
    assert.doesNotMatch(between, /\n  \},\n/, "the rule is inside this block");
    assert.match(between, /ignores: \["gateways\/web\/public\/vendor\/\*\*"\]/);
  });

  test("eslint reports no undefined identifier in the client bundle", () => {
    // The real check: run the gate with a JSON formatter, so the assertion is about
    // WHICH files were linted and what each of them reported — an exit code alone
    // says nothing about coverage, and a file that was never linted exits 0 too.
    const out = execFileSync(
      process.execPath,
      [
        join(repoRoot, "node_modules", "eslint", "bin", "eslint.js"),
        "--format",
        "json",
        ...clientFiles.map((f) => join(webRoot, f)),
      ],
      { cwd: repoRoot, encoding: "utf-8", stdio: "pipe" },
    );
    const results = JSON.parse(out) as {
      filePath: string;
      messages: { ruleId: string | null; message: string; line: number }[];
    }[];
    const seen = new Map(
      results.map((r) => [posixRelative(r.filePath), r.messages]),
    );
    for (const file of clientFiles) {
      const messages = seen.get(file);
      assert.ok(messages, file + " was linted");
      assert.deepEqual(
        messages!.map((m) => `${m.line}: ${m.ruleId}: ${m.message}`),
        [],
        file + " is clean",
      );
    }
    assert.equal(seen.size, clientFiles.length, "nothing extra was linted");
  });

  test("no client file disables the gate it is being held to", () => {
    // The lever an author under pressure pulls is a per-file directive, and it is
    // invisible to an exit code: with `/* eslint-disable no-undef */` at the top of
    // app.js, the shipped #734 shape lints clean (#734 review). A gate that can be
    // switched off by the code it guards is a comment, not a gate.
    for (const file of clientFiles) {
      const src = readFileSync(join(webRoot, file), "utf-8");
      assert.doesNotMatch(
        src,
        /eslint-disable[^*\n]*no-undef/,
        file + " must not disable no-undef",
      );
      assert.doesNotMatch(
        src,
        /\/\*\s*eslint-disable\s*\*\//,
        file + " must not disable every rule wholesale",
      );
    }
  });
});
