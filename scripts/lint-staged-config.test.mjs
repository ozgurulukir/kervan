// Pins the pre-commit routing in `lint-staged.config.js` (#1356).
//
//   node --test scripts/lint-staged-config.test.mjs
//
// Two levers of the local-gate slimming live in that config and neither shows up
// in the hook's exit code: the Rust entry used to run `cargo check` immediately
// after `cargo clippy -D warnings` with identical flags (a duplicate 29 s
// type-check pass), and the typecheck routing decides between a per-package
// `tsc` (4.7 s) and the whole tree (16 s).
//
// The routing assertions use ABSOLUTE paths, because that is what lint-staged
// hands a function task (`lib/generateTasks.js` resolves them against its cwd).
// Asserting on relative paths is how the `ui` routing looked correct while never
// firing in the real hook (#1356 review).

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import config, {
  packages,
  relativeToRoot,
  typecheckCommands,
} from "../lint-staged.config.js";

const ROOT = path.resolve(import.meta.dirname, "..");
const pkg = JSON.parse(
  fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
);

/** The staged path lint-staged would pass for a repo-relative `file`. */
const staged = (file) => path.join(ROOT, file);

/** Every command in a lint-staged entry, calling a function entry as lint-staged would. */
function commandsFor(entry, filenames) {
  return (entry ?? []).flatMap((step) =>
    typeof step === "function" ? step(filenames) : [step],
  );
}

/** Matches a package name against one root `workspaces` entry (`ui`, `gateways/*`). */
function matchesWorkspace(name, glob) {
  const pattern = glob
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replace(/\*/g, "[^/]*");
  return new RegExp(`^${pattern}$`).test(name);
}

describe("per-package typecheck routing", () => {
  test("an absolute ui path typechecks ui, not the whole tree", () => {
    // The case that regressed: `ui` was missing from `packages`, so every
    // SolidJS commit paid for the whole-tree typecheck.
    assert.deepEqual(typecheckCommands([staged("ui/src/app.tsx")]), [
      "npm run typecheck -w ui",
    ]);
  });

  test("an absolute path of each listed package routes to itself", () => {
    for (const name of packages) {
      const commands = typecheckCommands([staged(`${name}/src/x.ts`)]);
      assert.ok(commands.includes(`npm run typecheck -w ${name}`), name);
      if (name !== "ts-ipc") {
        assert.deepEqual(commands, [`npm run typecheck -w ${name}`], name);
      }
    }
  });

  test("ts-ipc keeps the whole-tree check as well", () => {
    // All four gateways typecheck against `kervan-ipc`: a change confined to
    // `ts-ipc` can break a file the per-package routing never visits, so the
    // whole-tree check stays (#1356 review).
    assert.deepEqual(typecheckCommands([staged("ts-ipc/cli.ts")]), [
      "npm run typecheck -w ts-ipc",
      "npm run typecheck",
    ]);
  });

  test("a root-level file still typechecks the whole tree", () => {
    assert.deepEqual(typecheckCommands([staged("app.ts")]), [
      "npm run typecheck",
    ]);
    assert.deepEqual(typecheckCommands(["app.ts"]), ["npm run typecheck"]);
    assert.deepEqual(typecheckCommands([]), ["npm run typecheck"]);
  });

  test("a file outside the repo root typechecks the whole tree", () => {
    // Not reachable through lint-staged, but the fallback must never be "check
    // nothing".
    assert.deepEqual(
      typecheckCommands([path.join(ROOT, "..", "elsewhere.ts")]),
      ["npm run typecheck"],
    );
    assert.equal(
      relativeToRoot(path.join(ROOT, "..", "elsewhere.ts"), ROOT),
      null,
    );
    assert.equal(relativeToRoot(ROOT, ROOT), null);
    assert.equal(
      relativeToRoot(staged("ui/src/app.tsx"), ROOT),
      "ui/src/app.tsx",
    );
  });

  test("a mixed commit runs the package check first, then the tree", () => {
    assert.deepEqual(
      typecheckCommands([staged("ui/src/app.tsx"), staged("tool.ts")]),
      ["npm run typecheck -w ui", "npm run typecheck"],
    );
  });

  test("Windows-shaped absolute paths normalize to POSIX", () => {
    // `path.relative` yields backslashes on Windows, where lint-staged still
    // passes `ui\src\app.tsx`; the routing must see `ui/src/app.tsx`.
    const winRoot = "C:\\repo";
    assert.equal(
      relativeToRoot("C:\\repo\\ui\\src\\app.tsx", winRoot),
      "ui/src/app.tsx",
    );
    assert.deepEqual(
      typecheckCommands(["C:\\repo\\ui\\src\\app.tsx"], { root: winRoot }),
      ["npm run typecheck -w ui"],
    );
  });

  test("no typecheck command carries a staged filename (#473)", () => {
    // The filenames are only ever compared, and the emitted commands are built
    // from the package list — never from the paths.
    const commands = typecheckCommands([
      staged("ui/src/$(touch pwned).tsx"),
      staged("a;b.ts"),
      "../../x.ts",
    ]);
    for (const command of commands) {
      assert.doesNotMatch(command, /\$|;|pwned|\.tsx?/);
    }
  });

  test("every listed package is a workspace with a typecheck script", () => {
    // The list is only as good as the workspaces behind it. A name the root
    // `workspaces` globs do not match would leave `npm run typecheck -w <name>`
    // failing the commit, and one without the script would exit 0 having
    // typechecked nothing.
    for (const name of packages) {
      assert.ok(
        pkg.workspaces.some((glob) => matchesWorkspace(name, glob)),
        `${name} is not matched by the root workspaces list (${pkg.workspaces.join(", ")})`,
      );
      const manifest = path.join(ROOT, name, "package.json");
      assert.ok(fs.existsSync(manifest), `${name}/package.json is missing`);
      assert.match(
        JSON.parse(fs.readFileSync(manifest, "utf8")).scripts?.typecheck ?? "",
        /\btsgo\b/,
        `${name} has no tsgo typecheck script`,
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
    // #1359 moved verify-all into a gate table, so `npm run check` can live
    // either in the npm script or in that table; both must not drop it.
    const verifyAll = [
      pkg.scripts["verify-all"],
      fs.readFileSync(path.join(ROOT, "scripts/verify-all.mjs"), "utf8"),
    ].join("\n");
    assert.match(verifyAll, /\bnpm run check\b/);
  });
});

describe("the non-Rust entries keep their shape", () => {
  test("a staged .sh still goes through shellcheck", () => {
    // The one entry that must stay a bare string: lint-staged appends the
    // staged paths itself (#577).
    assert.equal(config["*.sh"], "shellcheck");
  });

  test("staged TS/JS is formatted, linted and then routed", () => {
    const commands = commandsFor(config["*.{ts,tsx}"], [
      staged("ui/src/app.tsx"),
    ]);
    assert.deepEqual(commands, [
      "biome check --write --no-errors-on-unmatched",
      "npm run typecheck -w ui",
    ]);
  });
});
