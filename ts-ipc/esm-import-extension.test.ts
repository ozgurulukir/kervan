/**
 * Bug Condition Exploration Test — ESM Import Extension Fix
 *
 * This test verifies Property 1 (Bug Condition): every relative import
 * specifier in the affected ts-ipc/ files ends with `.js`.
 *
 * On UNFIXED code this test is EXPECTED TO FAIL, confirming the bug exists.
 *
 * Validates: Requirements 1.1, 1.2, 2.1, 2.2
 */
import { describe, it } from "node:test";
import * as assert from "node:assert";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

/** Files known to contain buggy relative imports */
const AFFECTED_FILES = ["cli.ts", "index.ts"];

/**
 * Extracted modules discovered from the FILESYSTEM, not a hand-maintained
 * list (adversarial review of #398): a silent hand-list gap was exactly how
 * the extracted cli/* modules lost scan coverage after the extraction.
 */
function listDirModules(relDir: string): string[] {
  const dir = path.join(path.dirname(fileURLToPath(import.meta.url)), relDir);
  return fs
    .readdirSync(dir)
    .filter((f) => f.endsWith(".ts") && !f.endsWith(".test.ts"))
    .sort()
    .map((f) => `${relDir}/${f}`);
}

const EXTRACTED_MODULES: string[] = [
  ...listDirModules("cli"),
  ...listDirModules("cli/commands"),
  ...listDirModules("gateway/commands"),
];

/**
 * Extract all import/export specifiers from a TypeScript source string.
 * Matches patterns like:
 *   import ... from 'specifier'
 *   export ... from 'specifier'
 */
function extractImportSpecifiers(source: string): string[] {
  const regex = /(?:import|export)\s+.*?\s+from\s+['"]([^'"]+)['"]/g;
  const specifiers: string[] = [];
  let match: RegExpExecArray | null;
  while ((match = regex.exec(source)) !== null) {
    specifiers.push(match[1]);
  }
  return specifiers;
}

/**
 * Bug condition from design doc:
 *   isBugCondition(specifier, file) =
 *     file IS IN affected set
 *     AND specifier STARTS WITH './'
 *     AND NOT specifier ENDS WITH '.js'
 */
function isBugCondition(specifier: string): boolean {
  // `.json` relative imports are valid ESM specifiers in their own right
  // (e.g. cli.ts's `import packageJson from "./package.json"`); only
  // extension-less TypeScript modules need the `.js` suffix.
  return (
    specifier.startsWith("./") &&
    !specifier.endsWith(".js") &&
    !specifier.endsWith(".json")
  );
}

describe("Property 1: Bug Condition — All relative imports include .js extension", () => {
  // fileURLToPath, not .pathname: on Windows pathname is "/C:/..." which
  // path.resolve turns into a bogus "C:\C:\..." drive-prefixed path.
  const dir = path.dirname(fileURLToPath(import.meta.url));

  for (const file of [...AFFECTED_FILES, ...EXTRACTED_MODULES]) {
    it(`${file}: every relative import specifier ends with .js`, () => {
      const filePath = path.join(dir, file);
      const source = fs.readFileSync(filePath, "utf-8");
      const specifiers = extractImportSpecifiers(source);

      // There must be at least one relative specifier in each core file
      const relativeSpecifiers = specifiers.filter(
        (s) => s.startsWith("./") || s.startsWith("../"),
      );
      if (AFFECTED_FILES.includes(file)) {
        assert.ok(
          specifiers.filter((s) => s.startsWith("./")).length > 0,
          `Expected at least one relative import in ${file}, found none`,
        );
      }

      // Assert every relative specifier ends with .js (or .json)
      for (const specifier of relativeSpecifiers) {
        assert.ok(
          !isBugCondition(specifier),
          `${file}: relative import '${specifier}' is missing .js extension`,
        );
      }
    });
  }
});

/**
 * Preservation Property Test — Bare Specifier Imports Unchanged
 *
 * Property 2: For all files in ts-ipc/, for all import specifiers that do NOT
 * start with './' or '../' (bare specifiers), assert the specifier has no .js
 * extension appended.
 *
 * This captures the full set of bare specifiers from UNFIXED code and verifies
 * they remain correct (no spurious .js extensions).
 *
 * Validates: Requirements 3.1, 3.2, 3.3
 */

/** All .ts source files in ts-ipc/ (excluding test files) */
const ALL_SOURCE_FILES = [
  "cli.ts",
  "client.ts",
  "clientConnect.ts",
  "clientNotifications.ts",
  "index.ts",
  "markdownRenderer.ts",
  "colors.ts",
  "controlChannel.ts",
  "daemon.ts",
  "images.ts",
  "logger.ts",
  "mcp.ts",
  "platform.ts",
  "security.ts",
  "toolHealth.ts",
  "search.ts",
  "sanitize.ts",
  ...EXTRACTED_MODULES,
];

/**
 * Known bare specifiers per file — intentional package and Node.js imports.
 * These are Node.js built-in and third-party package imports that must
 * never have .js appended.
 */
const KNOWN_BARE_SPECIFIERS: Record<string, string[]> = {
  "cli.ts": ["readline", "path", "fs", "node:crypto"],
  "client.ts": ["string_decoder"],
  "clientConnect.ts": ["net"],
  "clientNotifications.ts": [],
  "index.ts": [],
  "markdownRenderer.ts": [],
  "colors.ts": [],
  "controlChannel.ts": [],
  "daemon.ts": ["fs", "path"],
  "images.ts": ["node:fs", "node:os", "node:path", "node:crypto"],
  "logger.ts": ["fs"],
  "mcp.ts": [],
  "platform.ts": ["node:crypto", "node:fs", "node:net", "node:os", "node:path"],
  "security.ts": ["node:fs"],
  "toolHealth.ts": [],
  "search.ts": [],
  "sanitize.ts": [],
  // Extracted modules (#398) — discovered by glob for the import-scan
  // properties, but the snapshot map is explicit so a NEW bare import in
  // an extracted module fails loudly instead of being defaulted to [].
  "cli/spinner.ts": [],
  "cli/diag.ts": ["node:fs", "node:os"],
  "cli/doctor.ts": ["fs", "node:path"],
  "cli/globalRunners.ts": ["child_process", "fs"],
  "cli/sessions.ts": ["node:fs"],
  "cli/modelCmd.ts": ["node:fs"],
  "cli/status.ts": ["node:fs"],
  "cli/daemonStopTarget.ts": ["node:fs", "node:path"],
  "cli/commands/telegram.ts": ["node:child_process", "node:fs", "node:path"],
  "cli/commands/telegramGatewayScript.ts": ["node:fs", "node:path"],
  "cli/telegramGatewayScript.ts": ["node:fs", "node:path"],
  "cli/commands/telegramStopTarget.ts": ["node:fs", "node:path"],
  "cli/telemetryRunner.ts": ["node:fs"],
  "cli/completions.ts": ["path", "fs"],
  "cli/helpText.ts": [],
  "cli/oneShot.ts": [],
  "cli/imageExtract.ts": [],
  "cli/daemonStartup.ts": ["child_process"],
  "cli/voiceCommand.ts": ["readline", "path", "fs", "child_process"],
  "cli/voiceStopWait.ts": ["readline"],
  "cli/voiceTempPath.ts": ["path", "fs", "os"],
  "cli/pasteInput.ts": ["readline"],
  "cli/voiceRecorder.ts": ["node:child_process"],
  "cli/types.ts": ["readline"],
  "cli/atFileAttachments.ts": ["fs", "path"],
};

/**
 * Determine if a specifier is a bare specifier (not relative).
 * Bare specifiers do NOT start with './' or '../'.
 */
function isBareSpecifier(specifier: string): boolean {
  return !specifier.startsWith("./") && !specifier.startsWith("../");
}

describe("Property 2: Preservation — Bare specifier imports unchanged", () => {
  const dir = path.dirname(fileURLToPath(import.meta.url));

  for (const file of ALL_SOURCE_FILES) {
    it(`${file}: no bare specifier has .js extension appended`, () => {
      const filePath = path.join(dir, file);
      const source = fs.readFileSync(filePath, "utf-8");
      const specifiers = extractImportSpecifiers(source);
      const bareSpecifiers = specifiers.filter(isBareSpecifier);

      // Assert no bare specifier ends with .js
      for (const specifier of bareSpecifiers) {
        assert.ok(
          !specifier.endsWith(".js"),
          `${file}: bare specifier '${specifier}' should NOT have .js extension`,
        );
      }
    });

    it(`${file}: bare specifiers match known snapshot`, () => {
      const filePath = path.join(dir, file);
      const source = fs.readFileSync(filePath, "utf-8");
      const specifiers = extractImportSpecifiers(source);
      const bareSpecifiers = specifiers.filter(isBareSpecifier);
      const expected = KNOWN_BARE_SPECIFIERS[file] ?? [];

      assert.deepStrictEqual(
        bareSpecifiers.sort(),
        [...expected].sort(),
        `${file}: bare specifiers do not match expected snapshot. ` +
          `Found: [${bareSpecifiers.join(", ")}], Expected: [${expected.join(", ")}]`,
      );
    });
  }
});
