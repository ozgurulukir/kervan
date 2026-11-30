/**
 * `/project remove` (#788 B).
 *
 * The operator-facing guard is the thing worth pinning: a missing id must fail
 * closed with a usage line and no RPC, and a successful removal must say that
 * the directory was left alone. Asserted through `execute` with a fake client,
 * not by reading the command source.
 */
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { projectCommand } from "./project.js";
import type { CliContext } from "../types.js";

const ANSI = /\u001b\[[0-9;]*m/g;

interface Call {
  method: string;
  params?: Record<string, unknown>;
}

function context(calls: Call[], result: unknown = {}) {
  const out: string[] = [];
  const errs: string[] = [];
  const originalLog = console.log;
  const originalError = console.error;
  console.log = (...args: unknown[]) =>
    out.push(args.join(" ").replace(ANSI, ""));
  console.error = (...args: unknown[]) =>
    errs.push(args.join(" ").replace(ANSI, ""));
  const ctx = {
    client: {
      async call(method: string, params?: Record<string, unknown>) {
        calls.push({ method, params });
        if (result instanceof Error) throw result;
        return result;
      },
    },
    rl: { prompt() {} },
    isStreaming: false,
    currentText: "",
    toolCount: 0,
    queryStartTime: 0,
    startSpinner() {},
    stopSpinner() {},
    printPrompt() {},
    stageAttachment() {},
  } as unknown as CliContext;
  return {
    ctx,
    output: out,
    errors: errs,
    restore() {
      console.log = originalLog;
      console.error = originalError;
    },
  };
}

describe("/project remove (#788 B)", () => {
  it("fails closed with a usage line when no id is given", async () => {
    const calls: Call[] = [];
    const env = context(calls);
    try {
      await projectCommand.execute("remove", env.ctx);
      assert.deepEqual(calls, [], "no RPC for a missing target");
      assert.match(
        env.output.join("\n"),
        /Usage: \/project remove <id \| index>/,
      );
    } finally {
      env.restore();
    }
  });

  it("sends the id as id_prefix and says the directory was untouched", async () => {
    const calls: Call[] = [];
    const env = context(calls, {
      removed: true,
      project: { id: "abcd1234", cwd: "/projects/gone" },
    });
    try {
      await projectCommand.execute("remove abcd1234", env.ctx);
      assert.deepEqual(calls, [
        { method: "projectsRemove", params: { id_prefix: "abcd1234" } },
      ]);
      assert.match(
        env.output.join("\n"),
        /Removed \[abcd1234\] \/projects\/gone/,
      );
      assert.match(env.output.join("\n"), /directory was not touched/);
    } finally {
      env.restore();
    }
  });

  it("reports a daemon refusal instead of claiming success", async () => {
    const calls: Call[] = [];
    const env = context(calls, new Error("active team run"));
    try {
      await projectCommand.execute("remove abcd1234", env.ctx);
      assert.equal(calls.length, 1);
      assert.match(
        env.errors.join("\n"),
        /Failed to remove project: Error: active team run/,
      );
      assert.doesNotMatch(env.output.join("\n"), /✓ Removed/);
    } finally {
      env.restore();
    }
  });
});
