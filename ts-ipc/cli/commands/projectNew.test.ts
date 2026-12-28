/**
 * `/project new` quote-aware argument parsing (#1440).
 *
 * The CLI shares the gateway's `tokenizeArgs` so a quoted path containing
 * spaces registers the full path rather than truncating at the first space.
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

const created = (cwd: string) => ({
  project: { id: "abcd1234", cwd, description: "a desc" },
  switched: true,
});

describe("/project new quote-aware args (#1440)", () => {
  it("registers the full quoted path and the description", async () => {
    const calls: Call[] = [];
    const env = context(calls, created("/path/with space"));
    try {
      await projectCommand.execute('new "/path/with space" desc', env.ctx);
      assert.deepEqual(calls, [
        {
          method: "projectsNew",
          params: { cwd: "/path/with space", description: "desc" },
        },
      ]);
    } finally {
      env.restore();
    }
  });

  it("honours single quotes and multi-word quoted descriptions", async () => {
    const calls: Call[] = [];
    const env = context(calls, created("/tmp/my project"));
    try {
      await projectCommand.execute(
        `new '/tmp/my project' "core api service"`,
        env.ctx,
      );
      assert.deepEqual(calls, [
        {
          method: "projectsNew",
          params: { cwd: "/tmp/my project", description: "core api service" },
        },
      ]);
    } finally {
      env.restore();
    }
  });

  it("keeps unquoted paths and descriptions unchanged", async () => {
    const calls: Call[] = [];
    const env = context(calls, created("/path/plain"));
    try {
      await projectCommand.execute("new /path/plain desc", env.ctx);
      assert.deepEqual(calls, [
        {
          method: "projectsNew",
          params: { cwd: "/path/plain", description: "desc" },
        },
      ]);
    } finally {
      env.restore();
    }
  });

  it("omits description when only a quoted path is given", async () => {
    const calls: Call[] = [];
    const env = context(calls, created("/path/with space"));
    try {
      await projectCommand.execute('new "/path/with space"', env.ctx);
      assert.deepEqual(calls, [
        { method: "projectsNew", params: { cwd: "/path/with space" } },
      ]);
    } finally {
      env.restore();
    }
  });

  it("fails closed with usage when no path is given", async () => {
    const calls: Call[] = [];
    const env = context(calls);
    try {
      await projectCommand.execute("new", env.ctx);
      assert.deepEqual(calls, []);
      assert.match(
        env.output.join("\n"),
        /Usage: \/project new <path> \[description\]/,
      );
    } finally {
      env.restore();
    }
  });
});
