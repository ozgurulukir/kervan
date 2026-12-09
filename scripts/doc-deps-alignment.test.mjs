// Guard: shared document-extraction dependencies must resolve to ONE version
// across the npm workspaces that declare them.
//
// `kervan-ipc` (ts-ipc) and the telegram gateway both parse PDFs/DOCX, and the
// gateways install from a pruned per-workspace node set, so each declares its
// own dependency rows. Identical ranges hoist to a single copy today — but
// nothing stopped one workspace from bumping its range and silently shipping
// two copies with divergent extraction behavior. This pins the alignment; if
// you need to bump one, bump both (or accept the divergence consciously and
// change the expectation here).
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { describe, test } from "node:test";

const SHARED_DOC_DEPS = ["mammoth", "pdf-parse", "pdfkit"];

function workspacePackageJsons() {
  const out = execFileSync("git", ["ls-files", "*package.json"], {
    encoding: "utf8",
  });
  return out
    .split("\n")
    .filter(Boolean)
    .filter((p) => !p.includes("node_modules"))
    .map((p) => ({ path: p, pkg: JSON.parse(fs.readFileSync(p, "utf8")) }));
}

describe("shared doc-extraction dependency alignment", () => {
  test("every workspace that declares a shared doc dep uses the identical range", () => {
    for (const dep of SHARED_DOC_DEPS) {
      const declarers = workspacePackageJsons().filter(
        ({ pkg }) =>
          pkg.dependencies?.[dep] !== undefined ||
          pkg.devDependencies?.[dep] !== undefined,
      );
      assert.ok(
        declarers.length > 0,
        `${dep} is expected to be declared somewhere (ts-ipc or a gateway); if it left the tree entirely, update SHARED_DOC_DEPS`,
      );
      const ranges = declarers.map(
        ({ path, pkg }) =>
          `${dep}@${pkg.dependencies?.[dep] ?? pkg.devDependencies?.[dep]} (${path})`,
      );
      const first = declarers[0];
      const firstRange =
        first.pkg.dependencies?.[dep] ?? first.pkg.devDependencies?.[dep];
      for (const { pkg } of declarers) {
        const range = pkg.dependencies?.[dep] ?? pkg.devDependencies?.[dep];
        assert.equal(
          range,
          firstRange,
          `${dep} version ranges diverge across workspaces (would install two copies):\n  ${ranges.join("\n  ")}`,
        );
      }
    }
  });

  test("both doc-parsing surfaces agree on the same shared deps", () => {
    const pkgs = Object.fromEntries(
      workspacePackageJsons().map(({ path, pkg }) => [path, pkg]),
    );
    const tsIpc = pkgs["ts-ipc/package.json"];
    const telegram = pkgs["gateways/telegram/package.json"];
    assert.ok(tsIpc, "ts-ipc/package.json must exist");
    assert.ok(telegram, "gateways/telegram/package.json must exist");
    // These two surfaces both run the PDF/DOCX extraction paths; if one adds
    // a new extraction library the other does not share, either share the
    // range or extend SHARED_DOC_DEPS with a conscious decision.
    for (const dep of SHARED_DOC_DEPS) {
      const a = tsIpc.dependencies?.[dep] ?? tsIpc.devDependencies?.[dep];
      const b = telegram.dependencies?.[dep] ?? telegram.devDependencies?.[dep];
      if (a !== undefined && b !== undefined) {
        assert.equal(a, b, `${dep} diverges between ts-ipc and telegram`);
      }
    }
  });
});
