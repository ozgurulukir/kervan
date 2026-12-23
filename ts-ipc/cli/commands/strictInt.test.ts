// #1315 — strict positive-integer parsing for CLI /history, /telemetry trends,
// /telemetry events, and /mesh scan --timeout.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { historyCommands } from "./history.js";
import { telemetryCommand } from "./telemetry.js";
import { handleMeshScan } from "./meshActions.js";
import type { CliContext } from "../types.js";

function makeCtx() {
  const calls: Array<{ method: string; params: unknown }> = [];
  const ctx = {
    client: {
      async request(method: string, params?: unknown) {
        calls.push({ method, params });
        if (method === "talkTail") return { messages: [] };
        if (method === "telemetryTrends") return { count: 0, daily: [] };
        if (method === "telemetryEvents") return { events: [] };
        return {};
      },
      async call(method: string, params?: unknown) {
        calls.push({ method, params });
        return [];
      },
    },
    rl: { prompt() {} },
    startSpinner() {},
    stopSpinner() {},
    printPrompt() {},
  } as unknown as CliContext;
  return { ctx, calls };
}

async function captureErrors(fn: () => Promise<void>): Promise<string[]> {
  const errors: string[] = [];
  const orig = console.error;
  console.error = (...a: unknown[]) => {
    errors.push(a.join(" "));
  };
  try {
    await fn();
  } finally {
    console.error = orig;
  }
  return errors;
}

const BAD_INTS = ["5abc", "-3", "0", "2.0", "1e0"];

describe("strict positive-int CLI commands (#1315)", () => {
  it("/history rejects invalid counts without calling the daemon", async () => {
    for (const bad of BAD_INTS) {
      const { ctx, calls } = makeCtx();
      const errors = await captureErrors(async () => {
        await historyCommands[0].execute(bad, ctx);
      });
      assert.equal(calls.length, 0, bad);
      assert.match(errors.join("\n"), /positive integer/i, bad);
    }
  });

  it("/history accepts empty (default 10) and plain positive integers", async () => {
    const { ctx, calls } = makeCtx();
    await historyCommands[0].execute("", ctx);
    await historyCommands[0].execute("25", ctx);
    assert.deepEqual(calls, [
      { method: "talkTail", params: { count: 10 } },
      { method: "talkTail", params: { count: 25 } },
    ]);
  });

  it("/telemetry trends rejects invalid days without calling the daemon", async () => {
    for (const bad of BAD_INTS) {
      const { ctx, calls } = makeCtx();
      const errors = await captureErrors(async () => {
        await telemetryCommand.execute(`trends ${bad}`, ctx);
      });
      assert.equal(calls.length, 0, bad);
      assert.match(errors.join("\n"), /positive integer/i, bad);
    }
  });

  it("/telemetry events rejects invalid counts without calling the daemon", async () => {
    for (const bad of BAD_INTS) {
      const { ctx, calls } = makeCtx();
      const errors = await captureErrors(async () => {
        await telemetryCommand.execute(`events ${bad}`, ctx);
      });
      assert.equal(calls.length, 0, bad);
      assert.match(errors.join("\n"), /positive integer/i, bad);
    }
  });

  it("/mesh scan --timeout rejects missing and invalid values", async () => {
    for (const args of [
      ["--timeout"],
      ...BAD_INTS.map((b) => ["--timeout", b]),
    ]) {
      const { ctx, calls } = makeCtx();
      const errors = await captureErrors(async () => {
        await handleMeshScan(ctx, args);
      });
      assert.equal(calls.length, 0, args.join(" "));
      assert.match(errors.join("\n"), /positive integer/i, args.join(" "));
    }
  });

  it("/mesh scan --timeout accepts a valid positive integer", async () => {
    const { ctx, calls } = makeCtx();
    const origLog = console.log;
    console.log = () => {};
    try {
      await handleMeshScan(ctx, ["--timeout", "1500"]);
    } finally {
      console.log = origLog;
    }
    assert.deepEqual(calls, [
      { method: "meshScan", params: { probe: true, timeout_ms: 1500 } },
    ]);
  });
});
