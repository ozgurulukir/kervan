// Pins the pre-commit routing in `lint-staged.config.js` (#1356).
//
//   node --test scripts/lint-staged-config.test.mjs
//
// Two levers of the local-gate slimming live in that config and neither shows up
// in the hook's exit code: a package missing from `packages` sends every one of
// its files down the whole-tree `npm run typecheck` branch (16 s instead of
// 4.7 s, measured on 8 cores), and the Rust entry used to run `cargo check`
// immediately after `cargo clippy -D warnings` with identical flags (a
// duplicate 29 s type-check pass). Both regressions are silent, so both are
// pinned here rather than in prose.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import config, { packages, typecheckCommands } from "../lint-staged.config.js";

const ROOT = path.resolve(import.meta.dirname, "..");
const pkg = JSON.parse(
  fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
);

/** Every command in a lint-staged entry, calling a function entry as lint-staged would. */
function commandsFor(entry, filenames) {
  return (entry ?? []).flatMap((step) =>
    typeof step === "function" ? step(filenames) : [step],
  );
}

describe("per-package typecheck routing", () => {
  test("a ui file typechecks ui, not the whole tree", () => {
    // ui/src is the case that regressed: `ui` was missing from `packages`, so
    // every SolidJS commit paid for the whole-tree typecheck.
    assert.deepEqual(typecheckCommands(["ui/src/app.tsx"]), [
      "npm run typecheck -w ui",
    ]);
  });

  test("each listed package routes to itself", () => {
    for (const name of packages) {
      assert.ok(
        typecheckCommands([`${name}/src/x.ts`]).includes(
          `npm run typecheck -w ${name}`,
        ),
        name,
      );
    }
  });

  test("nested `gateways/*` packages still run the whole-tree check as well", () => {
    // `hasRootTs` compares the *first* path segment against the package list, so
    // `gateways/web/src/x.ts` reads as "not a package file" ("gateways" is not a
    // package name) and gets `npm run typecheck` on top of its own package
    // check — while a top-level package like `ui` gets only its own. That is
    // today's behaviour and it is *extra* coverage, so this PR leaves it alone:
    // narrowing it is a coverage decision of its own, tracked on the issue
    // (#1356) rather than taken here.
    assert.deepEqual(typecheckCommands(["gateways/web/src/x.ts"]), [
      "npm run typecheck -w gateways/web",
      "npm run typecheck",
    ]);
    assert.deepEqual(typecheckCommands(["ui/src/app.tsx"]), [
      "npm run typecheck -w ui",
    ]);
  });

  test("a root-level or unmatched .ts file still typechecks the whole tree", () => {
    assert.deepEqual(typecheckCommands(["app.ts"]), ["npm run typecheck"]);
    assert.deepEqual(typecheckCommands(["src/app.ts"]), ["npm run typecheck"]);
    assert.deepEqual(typecheckCommands([]), ["npm run typecheck"]);
  });

  test("a mixed commit runs the package check first, then the tree", () => {
    assert.deepEqual(typecheckCommands(["ui/src/app.tsx", "tool.ts"]), [
      "npm run typecheck -w ui",
      "npm run typecheck",
    ]);
  });

  test("no typecheck command carries a staged filename (#473)", () => {
    // The filenames are only ever compared, and the emitted commands are built
    // from the package list — never from the paths.
    const commands = typecheckCommands([
      "ui/src/$(touch pwned).tsx",
      "a;b.ts",
      "ui/../x.ts",
    ]);
    for (const command of commands) {
      assert.doesNotMatch(command, /\$|;|pwned|\.tsx?/);
    }
  });

  test("every listed package is a workspace with a typecheck script", () => {
    // The list is only as good as the workspaces behind it: a name with no
    // package would fail the commit with an npm error, and one without the
    // script would check nothing.
    for (const name of packages) {
      const manifest = path.join(ROOT, name, "package.json");
      assert.ok(fs.existsSync(manifest), `${name}/package.json is missing`);
      const text = fs.readFileSync(manifest, "utf8");
      assert.match(
        JSON.parse(text).scripts?.typecheck ?? "",
        /\btsc\b/,
        `${name} has no tsc typecheck script`,
      );
    }
  });
});

describe("the Rust entry runs clippy once", () => {
  const commands = commandsFor(config["*.rs"], []);

  test("rustfmt still formats the staged crate files", () => {
    assert.ok(commands.includes("rustfmt --edition 2021"));
  });

  test("clippy is the only cargo invocation, with -D warnings", () => {
    assert.deepEqual(
      commands.filter((c) => c.startsWith("cargo")),
      [
        "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings",
      ],
    );
  });

  test("the duplicate `cargo check` is gone from the hook", () => {
    assert.deepEqual(
      commands.filter((c) => /\bcargo\s+check\b/.test(c)),
      [],
    );
  });

  test("`cargo check` is still a gate elsewhere", () => {
    // Dropping it from the hook must not drop it from the gate set: it stays in
    // `npm run check` (which `verify-all` calls) and in CI.
    assert.match(
      pkg.scripts.check,
      /cargo check --workspace --all-targets --all-features --locked/,
    );
    assert.match(pkg.scripts["verify-all"], /\bnpm run check\b/);
  });
});

describe("the non-Rust entries keep their shape", () => {
  test("a staged .sh still goes through shellcheck", () => {
    // The one entry that must stay a bare string: lint-staged appends the
    // staged paths itself (#577).
    assert.equal(config["*.sh"], "shellcheck");
  });

  test("staged TS/JS is formatted, linted and then routed", () => {
    const commands = commandsFor(config["*.{ts,tsx}"], ["ui/src/app.tsx"]);
    assert.deepEqual(commands, [
      "prettier --write",
      "eslint --fix",
      "npm run typecheck -w ui",
    ]);
  });
});
