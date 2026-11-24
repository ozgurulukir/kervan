/**
 * REPL completion: slash-command names seeded from the modular command
 * registry plus the inline REPL table (registered on every handleLine call)
 * and file/@attachment path completion for the last token.
 */

import * as path from "path";
import * as fs from "fs";
import { allModularCommands } from "./commands/index.js";

/**
 * Slash-command completion names, derived from the same registries that
 * dispatch: the modular registry (seeded at load) plus the inline REPL
 * table (merged on every handleLine call — Set-add is idempotent). This
 * replaces the old hand-maintained COMMANDS const, which had already
 * drifted (/find, /mesh, /teams, /wake, /exit and /q were missing).
 */
const slashCompletionNames = new Set<string>();
for (const cmd of allModularCommands) {
  slashCompletionNames.add(cmd.name);
  for (const alias of cmd.aliases ?? []) slashCompletionNames.add(alias);
}
// Inline-only commands register when handleLine builds its table.
export function registerInlineCompletions(names: string[]): void {
  for (const n of names) slashCompletionNames.add(n);
}

/**
 * Get file path completions for the given partial path.
 */
export function getFileCompletions(partial: string): string[] {
  try {
    const dir = partial.includes("/") ? path.dirname(partial) : ".";
    const prefix = partial.includes("/") ? path.basename(partial) : partial;

    const dirPath = path.resolve(process.cwd(), dir);
    const entries = fs.readdirSync(dirPath, { withFileTypes: true });
    const matches: string[] = [];

    for (const entry of entries) {
      if (entry.name.startsWith(prefix)) {
        const full = dir === "." ? entry.name : path.join(dir, entry.name);
        matches.push(entry.isDirectory() ? full + "/" : full);
      }
    }
    return matches;
  } catch {
    return [];
  }
}

/**
 * Readline completer: handles command and file path completion.
 */
export function completer(line: string): [string[], string] {
  // Command completion
  if (line.startsWith("/")) {
    const matches = [...slashCompletionNames].filter((c) => c.startsWith(line));
    return [matches, line];
  }

  // File path completion on the last whitespace-separated token
  const tokens = line.split(/\s+/);
  const last = tokens[tokens.length - 1] || "";

  // @file completion for attachments
  if (last.startsWith("@")) {
    const partial = last.slice(1);
    const matches = getFileCompletions(partial).map((m) => "@" + m);
    return [matches.length > 0 ? matches : [last], last];
  }

  if (last.includes("/") || last.includes(".")) {
    const matches = getFileCompletions(last);
    return [matches.length > 0 ? matches : [last], last];
  }

  return [[], line];
}

// ═══════════════════════════════════════════════════════════════
