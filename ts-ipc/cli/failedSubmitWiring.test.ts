/**
 * #1509: a failed `submitMessage` must idle the turn it armed.
 *
 * `cli.ts` runs `main()` at import time, so — like `splash.wiring.test.ts`
 * — the entry module is parsed, not executed: this pins that the two
 * interactive submit catch blocks call `failTurn()` (stop spinner +
 * `resetTurnState`, zeroing the turn clock) instead of only stopping the
 * spinner. A comment or a dead call elsewhere cannot satisfy the AST
 * checks, and the behavioral half lives in `streamView.test.ts`
 * (`failTurn stops the spinner and idles the turn`).
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const here = path.dirname(fileURLToPath(import.meta.url));

function parse(rel: string): ts.SourceFile {
  const filePath = path.resolve(here, rel);
  return ts.createSourceFile(
    filePath,
    fs.readFileSync(filePath, "utf-8"),
    ts.ScriptTarget.Latest,
    true,
  );
}

/** Property-access names invoked as `x.<name>(...)` anywhere in the node. */
function memberCalls(root: ts.Node, name: string): ts.CallExpression[] {
  const calls: ts.CallExpression[] = [];
  const walk = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === name
    ) {
      calls.push(node);
    }
    ts.forEachChild(node, walk);
  };
  walk(root);
  return calls;
}

/** `catch` clauses whose block contains a call to `member`. */
function catchesCallingMember(
  source: ts.SourceFile,
  member: string,
): ts.CatchClause[] {
  const clauses: ts.CatchClause[] = [];
  const walk = (node: ts.Node): void => {
    if (ts.isCatchClause(node) && memberCalls(node, member).length > 0) {
      clauses.push(node);
    }
    ts.forEachChild(node, walk);
  };
  walk(source);
  return clauses;
}

describe("failed submitMessage idles the turn (#1509)", () => {
  test("typed REPL submit catch calls failTurn", () => {
    const source = parse("../cli.ts");
    const clauses = catchesCallingMember(source, "failTurn");
    assert.ok(
      clauses.length >= 1,
      "cli.ts submitMessage catch must call failTurn()",
    );
    // The failTurn call must guard the submitMessage RPC: the request
    // sits in the sibling try block, so check the parent TryStatement —
    // a failTurn in an unrelated catch would idle the wrong turn.
    const submitSite = clauses.some((clause) => {
      const parent = clause.parent;
      return (
        ts.isTryStatement(parent) &&
        parent.tryBlock.getText(source).includes('"submitMessage"')
      );
    });
    assert.ok(
      submitSite,
      "failTurn must be called from the catch of the submitMessage request",
    );
  });

  test("/voice submit catch calls failTurn via its reset seam", () => {
    const source = parse("./voiceCommand.ts");
    const clauses = catchesCallingMember(source, "failTurn");
    assert.ok(
      clauses.length >= 1,
      "voiceCommand submit catch must call failTurn()",
    );
    // The seam must be forwarded by the REPL wiring in cli.ts, or the
    // voice path would idle nothing.
    const cli = parse("../cli.ts");
    assert.ok(
      memberCalls(cli, "failTurn").length >= 1,
      "cli.ts must forward failTurn to the voice command deps",
    );
  });
});
