import { describe, it } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const pkgDir = path.dirname(fileURLToPath(import.meta.url));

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
    const regexes = globs.map(
      (g) =>
        new RegExp("^" + g.replace(/\./g, "\\.").replace(/\*/g, "[^/]+") + "$"),
    );
    const allTests = walkTestFiles(pkgDir);
    const missed = allTests.filter((f) => !regexes.some((re) => re.test(f)));
    assert.deepEqual(
      missed,
      [],
      `Test files missed by ts-ipc/package.json test script: ${missed.join(", ")}`,
    );
  });
});
