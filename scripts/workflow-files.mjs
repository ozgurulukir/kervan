// Reads `.github/workflows` for the offline CI guards.
//
// Shared by `ci-workflow.test.mjs` (a workflow GitHub refuses to parse) and
// `ci-gates.test.mjs` (a gate that can pass without running), so the parsing
// plumbing cannot drift between the two. Text only: these run offline with no
// YAML dependency.

import fs from "node:fs";
import path from "node:path";

export const ROOT = path.resolve(import.meta.dirname, "..");
const WORKFLOW_DIR = path.join(ROOT, ".github/workflows");

/** Every workflow file, as `{ name, text }`, sorted by file name. */
export function workflows() {
  return fs
    .readdirSync(WORKFLOW_DIR)
    .filter((name) => /\.ya?ml$/.test(name))
    .sort()
    .map((name) => ({
      name,
      text: fs.readFileSync(path.join(WORKFLOW_DIR, name), "utf8"),
    }));
}

/** Leading-whitespace width, i.e. the column the first non-space character is at. */
function indentOf(line) {
  return line.length - line.trimStart().length;
}

/**
 * Splits a document into blocks: each block is a line matching `startPattern`
 * plus its deeper-indented continuation, so a job or a step can be inspected
 * as one string.
 */
export function blocks(lines, startPattern) {
  // A global/sticky regex carries `lastIndex` between `.test` calls, which
  // silently drops every other block instead of failing loudly.
  if (startPattern.global || startPattern.sticky) {
    throw new Error("blocks(): startPattern must not be global or sticky");
  }
  const found = [];
  lines.forEach((line, index) => {
    if (!startPattern.test(line)) return;
    const indent = indentOf(line);
    const body = [line];
    for (let i = index + 1; i < lines.length; i += 1) {
      const next = lines[i];
      if (next.trim() !== "" && indentOf(next) <= indent) break;
      body.push(next);
    }
    found.push(body.join("\n"));
  });
  return found;
}
