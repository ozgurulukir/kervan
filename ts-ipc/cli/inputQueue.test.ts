/**
 * #1510: SIGINT abort must not reorder queued CLI inputs.
 *
 * While turn A is in flight the user types B and C (queued). Ctrl+C
 * aborted A and set `processingInput = false` but left the queue
 * intact, so when A's `handleLine` finally returned its drain loop —
 * or a freshly submitted D — ran B/C out of order. The queue now
 * discards on abort, and the stale drain loop is generation-guarded
 * so it cannot clear the processing flag owned by a post-abort input.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { InputQueue } from "./inputQueue.js";

const here = path.dirname(fileURLToPath(import.meta.url));

function deferred<T = void>() {
  let resolve!: (v: T | PromiseLike<T>) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe("InputQueue (#1510)", () => {
  test("queued inputs drain in submission order when no abort happens", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gate = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") await gate.promise;
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    await queue.submit("C", handler);
    assert.equal(queue.length, 2);
    gate.resolve();
    await runA;
    assert.deepEqual(executed, ["A", "B", "C"]);
    assert.equal(queue.isProcessing, false);
  });

  test("abort discards queued inputs so they never run after the aborted turn", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gate = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") await gate.promise;
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    await queue.submit("C", handler);

    // The SIGINT path: drop B and C, free the prompt immediately.
    const discarded = queue.discardQueued();
    assert.equal(discarded, 2);
    assert.equal(queue.length, 0);
    assert.equal(queue.isProcessing, false);

    gate.resolve();
    await runA;
    assert.deepEqual(executed, ["A"], "B and C must not run after the abort");

    // A post-abort input runs next, in its own right.
    await queue.submit("D", handler);
    assert.deepEqual(executed, ["A", "D"]);
  });

  test("stale drain loop cannot clear processing owned by a post-abort input", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gateA = deferred();
    const gateD = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") await gateA.promise;
      if (input === "D") await gateD.promise;
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    assert.equal(queue.discardQueued(), 1);

    // D is submitted while A's handler is still unwinding.
    const runD = queue.submit("D", handler);
    gateA.resolve();
    await runA;

    // A's finally must not flip processing back to idle: E queues.
    await queue.submit("E", handler);
    assert.deepEqual(
      executed,
      ["A", "D"],
      "E must wait for D, not run concurrently after A's stale loop ends",
    );

    gateD.resolve();
    await runD;
    assert.deepEqual(executed, ["A", "D", "E"]);
    assert.equal(queue.isProcessing, false);
  });

  test("handler throw drains queued inputs in order instead of stranding them", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gate = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") {
        await gate.promise;
        throw new Error("boom-A");
      }
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    await queue.submit("C", handler);
    gate.resolve();

    // The caller sees the first error, but only after B and C ran.
    await assert.rejects(runA, /boom-A/);
    assert.deepEqual(executed, ["A", "B", "C"]);
    assert.equal(queue.length, 0);
    assert.equal(queue.isProcessing, false);

    // D must not jump ahead of anything: nothing is left stranded.
    await queue.submit("D", handler);
    assert.deepEqual(executed, ["A", "B", "C", "D"]);
  });

  test("throwing queued handler does not stop the drain or hide the first error", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gate = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") await gate.promise;
      if (input === "B") throw new Error("boom-B");
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    await queue.submit("C", handler);
    gate.resolve();

    await assert.rejects(runA, /boom-B/);
    assert.deepEqual(executed, ["A", "B", "C"]);
    assert.equal(queue.isProcessing, false);
  });

  test("abort during a throwing handler still discards instead of resuming the drain", async () => {
    const queue = new InputQueue();
    const executed: string[] = [];
    const gateA = deferred();
    const gateD = deferred();
    const handler = async (input: string) => {
      executed.push(input);
      if (input === "A") {
        await gateA.promise;
        throw new Error("boom-A");
      }
      if (input === "D") await gateD.promise;
    };

    const runA = queue.submit("A", handler);
    await queue.submit("B", handler);
    assert.equal(queue.discardQueued(), 1);

    // D starts while A's throwing handler is still unwinding.
    const runD = queue.submit("D", handler);
    gateA.resolve();
    await assert.rejects(runA, /boom-A/);

    // A's error path must not resume draining or clear D's flag: E queues.
    await queue.submit("E", handler);
    assert.deepEqual(executed, ["A", "D"]);

    gateD.resolve();
    await runD;
    assert.deepEqual(executed, ["A", "D", "E"]);
    assert.equal(queue.isProcessing, false);
  });

  test("cli.ts SIGINT abort branch discards the input queue", () => {
    const filePath = path.resolve(here, "../cli.ts");
    const source = ts.createSourceFile(
      filePath,
      fs.readFileSync(filePath, "utf-8"),
      ts.ScriptTarget.Latest,
      true,
    );
    const sigintHandlers: ts.ArrowFunction[] = [];
    const walk = (node: ts.Node): void => {
      if (
        ts.isCallExpression(node) &&
        ts.isPropertyAccessExpression(node.expression) &&
        node.expression.name.text === "on" &&
        node.arguments[0]?.getText(source) === '"SIGINT"'
      ) {
        const handler = node.arguments[1];
        if (handler && ts.isArrowFunction(handler)) {
          sigintHandlers.push(handler);
        }
      }
      ts.forEachChild(node, walk);
    };
    walk(source);
    assert.equal(sigintHandlers.length, 1, "exactly one SIGINT handler");

    const handlerText = sigintHandlers[0].getText(source);
    assert.match(
      handlerText,
      /discardQueued\(\)/,
      "SIGINT abort must discard queued inputs instead of leaving them to drain out of order",
    );
    assert.match(
      handlerText,
      /Discarded/,
      "SIGINT abort must tell the user queued inputs were discarded",
    );
  });
});
