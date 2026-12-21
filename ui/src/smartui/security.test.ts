import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = path.dirname(fileURLToPath(import.meta.url));

function sourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...sourceFiles(full));
    else if (
      /\.(ts|tsx)$/.test(entry.name) &&
      !entry.name.endsWith(".test.ts")
    ) {
      out.push(full);
    }
  }
  return out;
}

describe("SmartUI source guard (#1238)", () => {
  it("uses zero raw-HTML sinks — dynamic strings render as text nodes only", () => {
    const banned = [
      "innerHTML",
      "outerHTML",
      "insertAdjacentHTML",
      "document.write",
    ];
    const files = sourceFiles(here);
    expect(files.length).toBeGreaterThan(10);
    for (const file of files) {
      const text = fs.readFileSync(file, "utf8");
      for (const token of banned) {
        expect(text.includes(token), `${file} must not contain ${token}`).toBe(
          false,
        );
      }
    }
  });

  it("routes every href through the http(s)-only guard", () => {
    const files = sourceFiles(here);
    const joined = files.map((f) => fs.readFileSync(f, "utf8")).join("\n");
    // Any literal href= assignment in JSX must go through safeHref.
    const hrefAssignments = joined.match(/href=\{[^}]*\}/g) ?? [];
    expect(hrefAssignments.length).toBeGreaterThan(0);
    for (const assignment of hrefAssignments) {
      expect(assignment).toContain("safeHref");
    }
  });
});
