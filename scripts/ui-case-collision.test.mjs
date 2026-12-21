// Guards `ui/src` against case-only file-name collisions —
// `node --test scripts/ui-case-collision.test.mjs`
//
// TypeScript resolves extensionless imports (`./Feed`) against every
// module extension, so `Feed.tsx` next to `feed.ts` is one module on a
// case-sensitive filesystem but two files differing only in casing on
// Windows: tsc fails there with TS1149/TS1261 while Linux stays green.
// The scan therefore runs on every host and groups by directory +
// lowercased stem over the extensions tsc resolves extensionlessly.

import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { describe, test } from "node:test";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const MODULE_EXTENSIONS = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
]);

/** Lowercased module stem of `name`, or null when tsc would not resolve it. */
function moduleStem(name) {
  const lower = name.toLowerCase();
  if (lower.endsWith(".d.ts")) return lower.slice(0, -".d.ts".length);
  const dot = lower.lastIndexOf(".");
  if (dot < 0) return null;
  return MODULE_EXTENSIONS.has(lower.slice(dot)) ? lower.slice(0, dot) : null;
}

/** Repo-relative paths that collide case-insensitively within one directory. */
export function findCaseCollisions(paths) {
  const byKey = new Map();
  for (const path of paths) {
    const slash = path.lastIndexOf("/");
    const stem = moduleStem(slash >= 0 ? path.slice(slash + 1) : path);
    if (stem === null) continue;
    const key = `${slash >= 0 ? path.slice(0, slash) : ""}::${stem}`;
    byKey.set(key, [...(byKey.get(key) ?? []), path]);
  }
  return [...byKey.values()]
    .filter((group) => group.length > 1)
    .map((group) => group.sort())
    .sort((a, b) => a[0].localeCompare(b[0]));
}

function listUiSources(root) {
  const paths = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile())
        paths.push(relative(root, full).split("\\").join("/"));
    }
  };
  walk(join(root, "ui", "src"));
  return paths;
}

describe("ui case-collision guard", () => {
  test("flags case-only stem pairs like Feed.tsx next to feed.ts", () => {
    const collisions = findCaseCollisions([
      "ui/src/smartui/Feed.tsx",
      "ui/src/smartui/feed.ts",
      "ui/src/smartui/form.ts",
    ]);
    assert.deepEqual(collisions, [
      ["ui/src/smartui/Feed.tsx", "ui/src/smartui/feed.ts"],
    ]);
  });

  test("ignores stylesheets and unrelated stems", () => {
    const collisions = findCaseCollisions([
      "ui/src/smartui/SmartUI.tsx",
      "ui/src/smartui/smartui.css",
      "ui/src/panels/graphInspector.ts",
      "ui/src/panels/GraphInspectorView.tsx",
    ]);
    assert.deepEqual(collisions, []);
  });

  test("ui/src has no case-only module collisions", () => {
    const root = dirname(dirname(fileURLToPath(import.meta.url)));
    const collisions = findCaseCollisions(listUiSources(root));
    assert.deepEqual(
      collisions,
      [],
      `case-only collisions break Windows tsc (TS1149): ${JSON.stringify(collisions)}`,
    );
  });
});
