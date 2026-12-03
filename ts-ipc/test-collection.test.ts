import { describe, it } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const pkgDir = path.dirname(fileURLToPath(import.meta.url));

/** Escape every regex metacharacter, backslash included: a partial escape is none. */
const escapeRegExp = (value: string): string =>
  value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Reject every file whose name a `package.json` test glob does not collect. */
const globToRegExp = (glob: string): RegExp => {
  const pattern = glob.split("*").map(escapeRegExp).join("[^/]+");
  return new RegExp(`^${pattern}$`);
};

function walkTestFiles(dir: string, rel = ""): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === "dist") continue;
    const nextRel = rel ? `${rel}/${entry.name}` : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkTestFiles(full, nextRel));
    } else if (entry.name.endsWith(".test.ts")) {
      out.push(nextRel);
    }
  }
  return out;
}

describe("ts-ipc test collection (#676)", () => {
  it("package.json test globs collect every *.test.ts file in ts-ipc", () => {
    const pkg = JSON.parse(
      fs.readFileSync(path.join(pkgDir, "package.json"), "utf-8"),
    ) as { scripts: { test: string } };
    const globs = [...pkg.scripts.test.matchAll(/"([^"]+\.test\.ts)"/g)].map(
      (m) => m[1],
    );
    // Every metacharacter is escaped and `*` becomes the only wildcard, so a
    // glob cannot contribute pattern syntax of its own (CodeQL
    // js/incomplete-sanitization: escaping dots but not backslashes leaves the
    // next character an escape).
    const regexes = globs.map((glob) => globToRegExp(glob));
    const allTests = walkTestFiles(pkgDir);
    const missed = allTests.filter((f) => !regexes.some((re) => re.test(f)));
    assert.deepEqual(
      missed,
      [],
      `Test files missed by ts-ipc/package.json test script: ${missed.join(", ")}`,
    );
  });
});
