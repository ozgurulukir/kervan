import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { MAX_FIND_LIMIT } from "../../gateway/commands/find.js";
import type { CliContext } from "../types.js";
import { findCommand } from "./find.js";

interface FindExecHarness {
  ctx: CliContext;
  calls: Array<{ method: string; params: Record<string, unknown> }>;
  spinnerStarts: string[];
  spinnerStops: number;
  prompts: number;
}

function makeHarness(): FindExecHarness {
  const harness: FindExecHarness = {
    ctx: undefined as unknown as CliContext,
    calls: [],
    spinnerStarts: [],
    spinnerStops: 0,
    prompts: 0,
  };
  harness.ctx = {
    client: {
      async call(method: string, params: Record<string, unknown>) {
        harness.calls.push({ method, params });
        return { count: 0, results: [] };
      },
    },
    startSpinner(msg: string) {
      harness.spinnerStarts.push(msg);
    },
    stopSpinner() {
      harness.spinnerStops += 1;
    },
    rl: {
      prompt() {
        harness.prompts += 1;
      },
    },
  } as unknown as CliContext;
  return harness;
}

async function runFind(
  args: string,
): Promise<{ lines: string[]; harness: FindExecHarness }> {
  const harness = makeHarness();
  const lines: string[] = [];
  const original = console.log;
  console.log = (...parts: unknown[]) => {
    lines.push(parts.join(" "));
  };
  try {
    await findCommand.execute(args, harness.ctx);
  } finally {
    console.log = original;
  }
  return { lines, harness };
}

describe("CLI /find --limit validation (#1528)", () => {
  test("rejects invalid --limit without starting spinner or calling RPC", async () => {
    const badInputs = [
      "foo --limit -3",
      "foo --limit 5abc",
      "foo --limit",
      "foo --limit=0",
      "foo --limit 00",
      "foo --limit 1e5",
      "--limit -3",
    ];

    for (const input of badInputs) {
      const { lines, harness } = await runFind(input);
      const output = lines.join("\n");
      assert.match(output, /Invalid --limit/, input);
      assert.match(output, /Usage:/, input);
      assert.equal(harness.prompts, 1, input);
      assert.equal(harness.calls.length, 0, input);
      assert.equal(harness.spinnerStarts.length, 0, input);
    }
  });

  test("forwards valid --limit and clamps values above MAX_FIND_LIMIT", async () => {
    const clamped = await runFind("foo --limit 50");
    assert.equal(clamped.harness.calls.length, 1);
    assert.equal(clamped.harness.calls[0].method, "unifiedSearch");
    assert.equal(clamped.harness.calls[0].params.query, "foo");
    assert.equal(clamped.harness.calls[0].params.limit, MAX_FIND_LIMIT);
    assert.equal(clamped.harness.spinnerStarts.length, 1);
    assert.equal(clamped.harness.spinnerStops, 1);
    assert.equal(clamped.harness.prompts, 1);

    const exact = await runFind("foo --limit=7");
    assert.equal(exact.harness.calls.length, 1);
    assert.equal(exact.harness.calls[0].method, "unifiedSearch");
    assert.equal(exact.harness.calls[0].params.query, "foo");
    assert.equal(exact.harness.calls[0].params.limit, 7);
    assert.equal(exact.harness.spinnerStarts.length, 1);
    assert.equal(exact.harness.spinnerStops, 1);
    assert.equal(exact.harness.prompts, 1);
  });
});
