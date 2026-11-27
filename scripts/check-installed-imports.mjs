// Verifies that every bare import of an installed entry point can be resolved
// from the directory that entry lives in — i.e. the check a launcher performs
// on its first line at runtime, moved to install time (#743).
//
// The installer deploys the monorepo as a "mini workspace root": one hoisted
// node_modules plus whatever npm refused to hoist. Whether a given package
// ended up in the root tree or in a workspace's own tree is the lockfile's
// decision, and getting it wrong is invisible until a launcher runs — which is
// how kervan-tui shipped importing `react` from a tree that had none.
//
// Resolution here mirrors node's node_modules lookup (walk up from the entry's
// directory) rather than loading the entry: loading executes it. That answers
// exactly the ERR_MODULE_NOT_FOUND class of failure, not `exports` map
// restrictions or a broken inner file.
//
// Usage: node scripts/check-installed-imports.mjs --root <dir> <entry>...

import fs from "node:fs";
import path from "node:path";
import { isBuiltin } from "node:module";
import { pathToFileURL } from "node:url";

const SPECIFIER = /(?:\bfrom\s*|\bimport\s*\(?\s*)["']([^"']+)["']/g;

/** Bare specifiers an entry imports (relative, absolute and node: are skipped). */
export function importedPackages(source) {
  const found = new Set();
  for (const [, specifier] of source.matchAll(SPECIFIER)) {
    if (specifier.startsWith(".") || specifier.startsWith("/")) continue;
    const name = packageName(specifier);
    if (isBuiltin(name) || isBuiltin(specifier)) continue;
    found.add(name);
  }
  return [...found].sort();
}

/** `react/jsx-runtime` → `react`; `@scope/pkg/sub` → `@scope/pkg`. */
export function packageName(specifier) {
  const parts = specifier.split("/");
  return specifier.startsWith("@") ? parts.slice(0, 2).join("/") : parts[0];
}

/** node's lookup: `<dir>/node_modules/<name>`, then each ancestor. */
export function resolveFrom(startDir, name) {
  let dir = path.resolve(startDir);
  for (;;) {
    const candidate = path.join(dir, "node_modules", name);
    if (fs.existsSync(candidate)) return candidate;
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

/** Every entry's unresolvable packages, as `{ entry, missing[] }`. */
export function unresolvedImports(root, entries) {
  const problems = [];
  for (const entry of entries) {
    const file = path.join(root, entry);
    if (!fs.existsSync(file)) {
      problems.push({ entry, missing: ["<entry file is not installed>"] });
      continue;
    }
    const dir = path.dirname(file);
    const missing = importedPackages(fs.readFileSync(file, "utf8")).filter(
      (name) => !resolveFrom(dir, name),
    );
    if (missing.length > 0) problems.push({ entry, missing });
  }
  return problems;
}

function main(argv) {
  const rootIndex = argv.indexOf("--root");
  const root = rootIndex === -1 ? null : argv[rootIndex + 1];
  const entries = argv.filter(
    (arg, i) => !arg.startsWith("--") && i !== rootIndex + 1,
  );
  if (!root || entries.length === 0) {
    console.error(
      "usage: check-installed-imports.mjs --root <install dir> <entry>...",
    );
    return 2;
  }

  const problems = unresolvedImports(root, entries);
  for (const { entry, missing } of problems) {
    for (const name of missing) {
      console.error(
        `✗ ${entry}: cannot resolve '${name}' — launching it would fail with ERR_MODULE_NOT_FOUND`,
      );
    }
  }
  if (problems.length > 0) {
    console.error(
      "✗ the installed tree cannot run the entries above; the destination is missing package dependencies",
    );
    return 1;
  }
  console.log(
    `✓ ${entries.length} entries resolve every package they import → ${root}`,
  );
  return 0;
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href
) {
  process.exitCode = main(process.argv.slice(2));
}
