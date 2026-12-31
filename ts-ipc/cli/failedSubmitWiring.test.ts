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

/** Identifier calls `name(...)` anywhere in the node. */
function identifierCalls(root: ts.Node, name: string): ts.CallExpression[] {
  const calls: ts.CallExpression[] = [];
  const walk = (node: ts.Node): void => {
    if (
      ts.isCallExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === name
    ) {
      calls.push(node);
    }
    ts.forEachChild(node, walk);
  };
  walk(root);
  return calls;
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

  test("/voice submit catch calls failTurn via its required reset seam", () => {
    const source = parse("./voiceCommand.ts");
    const clauses = catchesCallingMember(source, "failTurn");
    assert.ok(
      clauses.length >= 1,
      "voiceCommand submit catch must call failTurn()",
    );
    // The catch's call must be unconditional: `deps.failTurn?.()` is
    // the pre-fix shape again — a caller omitting the seam runs no
    // teardown at all (even the old stopSpinner fallback is gone).
    const unconditional = clauses.some((clause) =>
      memberCalls(clause, "failTurn").some(
        (call) =>
          ts.isPropertyAccessExpression(call.expression) &&
          !call.expression.questionDotToken,
      ),
    );
    assert.ok(
      unconditional,
      "voice submit catch must call failTurn() unconditionally, not via `?.`",
    );
    // The seam itself must be required on VoiceCommandDeps: an
    // optional `failTurn?` compiles a caller that forgets to wire
    // it, silently restoring the #1509 defect on the voice path.
    const iface = source.statements.find(
      (s): s is ts.InterfaceDeclaration =>
        ts.isInterfaceDeclaration(s) && s.name.text === "VoiceCommandDeps",
    );
    assert.ok(iface, "VoiceCommandDeps interface must exist");
    const member = iface.members.find(
      (m): m is ts.PropertySignature =>
        ts.isPropertySignature(m) && m.name?.getText(source) === "failTurn",
    );
    assert.ok(member, "VoiceCommandDeps must declare failTurn");
    assert.equal(
      member.questionToken,
      undefined,
      "VoiceCommandDeps.failTurn must be required, not optional",
    );

    // The seam must be forwarded inside the runVoiceInput({...})
    // object literal specifically — a file-wide failTurn count also
    // matches the typed-REPL catch and so cannot detect a deleted
    // voice forwarding block.
    const cli = parse("../cli.ts");
    const forwarded = identifierCalls(cli, "runVoiceInput").some((call) => {
      const arg = call.arguments[0];
      return (
        arg !== undefined &&
        ts.isObjectLiteralExpression(arg) &&
        arg.properties.some(
          (p): p is ts.PropertyAssignment =>
            ts.isPropertyAssignment(p) &&
            p.name.getText(cli) === "failTurn" &&
            memberCalls(p.initializer, "failTurn").length >= 1,
        )
      );
    });
    assert.ok(
      forwarded,
      "cli.ts must forward failTurn inside the runVoiceInput deps object",
    );
  });
});
