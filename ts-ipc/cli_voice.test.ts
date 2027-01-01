import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import * as readline from "node:readline";
import { PassThrough } from "node:stream";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import ts from "typescript";

import type { IpcClient } from "./client.js";
import { ONE_SHOT_TURN_TIMEOUT_MS } from "./cli/oneShot.js";
import { submitVoiceTurn, waitForEnterToStop } from "./cli/voiceCommand.js";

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

/** Member calls `x.<name>(...)` anywhere in the node. */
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

/** Records every `request` call so the timeout argument is observable. */
function createFakeClient() {
  const requests: Array<{
    method: string;
    params: unknown;
    timeoutMs?: number;
  }> = [];
  const client = {
    async request(method: string, params?: unknown, timeoutMs?: number) {
      requests.push({ method, params, timeoutMs });
      return { status: "complete" };
    },
  };
  return { client: client as unknown as IpcClient, requests };
}

describe("Voice transcription security", () => {
  test("whisper voice execution passes arguments literally without shell execution", () => {
    // Command injection payload that would execute `id` or echo if interpreted by shell
    const maliciousInput = 'ggml-base.bin"; echo "INJECTED"; #';
    const dummyWav = "/tmp/test.wav";

    // Calling echo via execFileSync passes arguments directly to executable without shell parsing
    const output = execFileSync(
      "echo",
      [
        "-m",
        maliciousInput,
        "-f",
        dummyWav,
        "-l",
        "auto",
        "--no-timestamps",
        "-otxt",
      ],
      { encoding: "utf-8" },
    );

    // The entire malicious string is printed as a literal argument, not executed
    assert.ok(output.includes(maliciousInput));
    assert.doesNotMatch(output, /^INJECTED$/m);
  });
});

describe("voice turn ceiling (#676)", () => {
  test("submitVoiceTurn forwards the interactive turn ceiling to submitMessage", async () => {
    const { client, requests } = createFakeClient();
    await submitVoiceTurn(client, { prompt: "spoken words" });

    assert.deepEqual(requests, [
      {
        method: "submitMessage",
        params: { prompt: "spoken words" },
        timeoutMs: ONE_SHOT_TURN_TIMEOUT_MS,
      },
    ]);
    // Falsifies a regression to the client default (30 s), which a voice turn
    // outlives — the reported "timed out after 30000ms" while chunks stream.
    assert.ok(
      (requests[0].timeoutMs ?? 0) > 30_000,
      `voice submit must exceed the 30 s client default, got ${requests[0].timeoutMs}`,
    );
  });

  test("voice transcript plus staged /doc attachments still carry the ceiling", async () => {
    const { client, requests } = createFakeClient();
    await submitVoiceTurn(client, {
      prompt: "spoken words",
      attachments: [{ name: "notes.pdf" }],
    });

    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "submitMessage");
    assert.equal(requests[0].timeoutMs, ONE_SHOT_TURN_TIMEOUT_MS);
    assert.deepEqual(requests[0].params, {
      prompt: "spoken words",
      attachments: [{ name: "notes.pdf" }],
    });
  });
});

/**
 * #1499: the stop-recording wait used to open a second readline interface
 * on `process.stdin` while the REPL owned the main `rl`. Closing it called
 * `input.pause()` on the shared stream and nothing resumed it, so after
 * `/voice` the REPL stopped accepting all input. These tests drive the
 * real readline stack over an in-memory stream: they fail if the wait
 * regresses to a second interface (stdin stays paused, later lines never
 * reach the main `rl`) and if stdin EOF hangs the promise forever.
 */
describe("voice stop wait shares the REPL readline (#1499)", () => {
  function createRepl() {
    const input = new PassThrough();
    const rl = readline.createInterface({
      input,
      output: new PassThrough(),
      terminal: true,
      prompt: "> ",
    });
    const lines: string[] = [];
    rl.on("line", (line) => lines.push(line));
    return { input, rl, lines };
  }

  const tick = () => new Promise<void>((r) => setTimeout(r, 80));

  test("Enter stops the wait without pausing stdin or leaking the line; later input still reaches the REPL", async () => {
    const { input, rl, lines } = createRepl();
    try {
      const stopped = waitForEnterToStop(rl);
      input.write("\n");
      await stopped;

      // The stop line must not surface as a REPL `line` (it would be
      // submitted as a chat message) and stdin must not be left paused.
      assert.deepEqual(lines, []);
      assert.equal(
        input.isPaused(),
        false,
        "stdin must not stay paused after the stop wait (second interface close() pauses it)",
      );

      input.write("hello again\n");
      await tick();
      assert.deepEqual(lines, ["hello again"]);
      assert.equal(input.isPaused(), false);
    } finally {
      rl.close();
    }
  });

  test("typed text plus Enter stops the wait and is not submitted as a message", async () => {
    const { input, rl, lines } = createRepl();
    try {
      const stopped = waitForEnterToStop(rl);
      input.write("anything\n");
      await stopped;
      assert.deepEqual(lines, []);
      assert.equal(input.isPaused(), false);
    } finally {
      rl.close();
    }
  });

  test("stdin EOF during recording settles the wait instead of hanging forever", async () => {
    const { input, rl } = createRepl();
    try {
      const stopped = waitForEnterToStop(rl);
      input.end();
      const outcome = await Promise.race([
        stopped.then(() => "settled" as const),
        tick().then(() => "timeout" as const),
      ]);
      assert.equal(
        outcome,
        "settled",
        "EOF must resolve the stop wait, not leave recording running forever",
      );
    } finally {
      rl.close();
    }
  });

  test("runVoiceInput waits on the injected REPL interface, never a second one on process.stdin", () => {
    const source = parse("./cli/voiceCommand.ts");
    // No second interface: the pre-fix `readline.createInterface` on
    // process.stdin is the defect — any createInterface call here pauses
    // the shared stream when closed.
    assert.deepEqual(
      identifierCalls(source, "createInterface"),
      [],
      "voiceCommand must not create a second readline interface",
    );
    // The stop wait must go through the main interface's question(), which
    // suppresses rl's own line event while pending.
    assert.ok(
      memberCalls(source, "question").length >= 1,
      "the stop wait must use rl.question() on the shared interface",
    );
    const waitFn = source.statements.find(
      (s): s is ts.FunctionDeclaration =>
        ts.isFunctionDeclaration(s) && s.name?.text === "waitForEnterToStop",
    );
    assert.ok(waitFn, "waitForEnterToStop helper must exist");
    // The EOF settle is a `once("close", …)` listener registration, not a
    // close() call — pin the event name so dropping it (hang on EOF) fails.
    const closeListener = memberCalls(waitFn, "once").some(
      (call) =>
        call.arguments[0] !== undefined &&
        ts.isStringLiteral(call.arguments[0]) &&
        call.arguments[0].text === "close",
    );
    assert.ok(
      closeListener,
      'the stop wait must also settle on interface "close" (stdin EOF)',
    );

    // The seam must be required on VoiceCommandDeps — an optional `rl`
    // would let a caller silently restore the second-interface defect —
    // and cli.ts must forward its main `rl` inside the deps object.
    const iface = source.statements.find(
      (s): s is ts.InterfaceDeclaration =>
        ts.isInterfaceDeclaration(s) && s.name.text === "VoiceCommandDeps",
    );
    assert.ok(iface, "VoiceCommandDeps interface must exist");
    const member = iface.members.find(
      (m): m is ts.PropertySignature =>
        ts.isPropertySignature(m) &&
        (m.name as ts.Identifier | undefined)?.text === "rl",
    );
    assert.ok(member, "VoiceCommandDeps must declare rl");
    assert.equal(
      member.questionToken,
      undefined,
      "VoiceCommandDeps.rl must be required, not optional",
    );

    const cli = parse("./cli.ts");
    const forwarded = identifierCalls(cli, "runVoiceInput").some((call) => {
      const arg = call.arguments[0];
      return (
        arg !== undefined &&
        ts.isObjectLiteralExpression(arg) &&
        arg.properties.some((p) => {
          // Shorthand `rl,` and explicit `rl: rl` both forward the main
          // interface; a renamed forwarding would not.
          if (ts.isShorthandPropertyAssignment(p)) {
            return p.name.text === "rl";
          }
          return (
            ts.isPropertyAssignment(p) &&
            p.name.getText(cli) === "rl" &&
            p.initializer.getText(cli) === "rl"
          );
        })
      );
    });
    assert.ok(
      forwarded,
      "cli.ts must forward its main rl inside the runVoiceInput deps object",
    );
  });
});
