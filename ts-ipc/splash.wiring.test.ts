/**
 * The splash is only worth pinning if something actually prints it.
 *
 * `splash.test.ts` proves `renderSplash()` draws the right thing; this file
 * proves `cli.ts` calls it, and only where a splash belongs. A text search is
 * not enough — `// printSplash()` satisfies a regex — so cli.ts is parsed and
 * the syntax tree is inspected: comments carry no calls, and only real string
 * literals can smuggle a stale name past a grep.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

interface CliFacts {
  /** Module specifiers from which `printSplash` is imported. */
  importedFrom: string[];
  /** Every real call to `printSplash`. */
  calls: ts.CallExpression[];
  /** Every string literal and template literal in the file. */
  strings: string[];
  source: ts.SourceFile;
}

/** Parses cli.ts once and reports what the syntax tree actually contains. */
function inspectCli(): CliFacts {
  const here = path.dirname(fileURLToPath(import.meta.url));
  const cliPath = path.resolve(here, "cli.ts");
  const raw = fs.readFileSync(cliPath, "utf-8");
  const source = ts.createSourceFile(
    cliPath,
    raw,
    ts.ScriptTarget.Latest,
    true,
  );
  const facts: CliFacts = { importedFrom: [], calls: [], strings: [], source };

  const walk = (node: ts.Node): void => {
    if (
      ts.isImportDeclaration(node) &&
      ts.isStringLiteral(node.moduleSpecifier)
    ) {
      const named = node.importClause?.namedBindings;
      if (named && ts.isNamedImports(named)) {
        for (const element of named.elements) {
          const imported = element.propertyName ?? element.name;
          if (imported.text === "printSplash") {
            facts.importedFrom.push(node.moduleSpecifier.text);
          }
        }
      }
    }
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === "printSplash"
    ) {
      facts.calls.push(node);
    }
    if (ts.isStringLiteral(node) || ts.isTemplateLiteral(node)) {
      facts.strings.push(node.getText(source));
    }
    ts.forEachChild(node, walk);
  };

  walk(source);
  return facts;
}

describe("cli splash wiring", () => {
  test("cli.ts calls the splash exactly once, from ./splash.js", () => {
    const facts = inspectCli();
    assert.deepEqual(
      facts.importedFrom,
      ["./splash.js"],
      "cli.ts must import printSplash from ./splash.js",
    );
    assert.equal(
      facts.calls.length,
      1,
      "cli.ts must call printSplash() exactly once",
    );
  });

  test("the splash call is gated to interactive sessions", () => {
    // Piped one-shot output must stay machine-readable; an ungated splash
    // would corrupt it.
    const facts = inspectCli();
    const call = facts.calls[0];
    assert.ok(call, "printSplash() must be called at all");

    let gated = false;
    for (let node: ts.Node | undefined = call; node; node = node.parent) {
      if (!ts.isIfStatement(node)) continue;
      const inside =
        node.thenStatement.getStart(facts.source) <=
          call.getStart(facts.source) &&
        call.getEnd() <= node.thenStatement.getEnd();
      if (
        inside &&
        /^!\s*isOneShot$/.test(node.expression.getText(facts.source).trim())
      ) {
        gated = true;
      }
    }
    assert.ok(
      gated,
      "printSplash() must run inside an interactive-only (!isOneShot) block",
    );
  });

  test("no string in cli.ts renders the pre-rebrand name", () => {
    // The original bug rendered the old name letter-spaced, which a plain grep
    // for the token never matched.
    for (const literal of inspectCli().strings) {
      assert.ok(
        !/B\s*a\s*o\s*C\s*l\s*a\s*w/i.test(literal),
        `stale name in cli.ts: ${literal}`,
      );
    }
  });
});
