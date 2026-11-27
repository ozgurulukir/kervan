import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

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

describe("static client scope gate (#734)", () => {
  test("every hand-written client file is in the linted set", () => {
    // Named, not pattern-matched from the filesystem: a new bundle gains lint
    // coverage by being written down here, which is the point where someone reads
    // the reason it exists.
    assert.deepEqual(clientFiles, [
      "public/a11y.js",
      "public/app.js",
      "public/attachments.js",
      "public/panels.js",
      "public/reconnect.js",
      "public/rpcErrorGuard.js",
      "public/smartui.js",
      "public/stream-ux.js",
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
    // The real check: run the gate. `execFileSync` throws on a non-zero exit, and
    // its stderr is the diagnostic, so a failure here reads like the lint output
    // rather than like an assertion.
    let out = "";
    try {
      out = execFileSync(
        process.execPath,
        [
          join(repoRoot, "node_modules", "eslint", "bin", "eslint.js"),
          ...clientFiles.map((f) => join(webRoot, f)),
        ],
        { cwd: repoRoot, encoding: "utf-8", stdio: "pipe" },
      );
    } catch (e) {
      const err = e as { stdout?: string; stderr?: string };
      assert.fail(
        "eslint findings in the client bundle:\n" +
          (err.stdout || "") +
          (err.stderr || ""),
      );
    }
    // A clean run is silent; anything printed is a finding that did not fail the
    // exit code, which would be a hole in the gate itself.
    assert.equal(out.trim(), "");
  });
});
