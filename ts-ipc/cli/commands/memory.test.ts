import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { memoryCommand } from "./memory.js";
import type { CliContext } from "../types.js";

function makeContext(
  request: (method: string, params?: unknown) => Promise<unknown>,
): { ctx: CliContext; lines: string[] } {
  const lines: string[] = [];
  const ctx = {
    client: { request },
    rl: { prompt: () => {} },
  } as unknown as CliContext;
  return { ctx, lines };
}

async function run(
  args: string,
  request: (method: string, params?: unknown) => Promise<unknown>,
): Promise<string[]> {
  const { ctx, lines } = makeContext(request);
  const original = console.log;
  console.log = (...parts: unknown[]) => {
    lines.push(parts.join(" "));
  };
  try {
    await memoryCommand.execute(args, ctx);
  } finally {
    console.log = original;
  }
  return lines;
}

const memories = [
  {
    id: "aaaa1111",
    category: "fact",
    content: "project uses Rust",
    importance: 0.5,
  },
  {
    id: "bbbb2222",
    category: "decision",
    content: "use JSONL",
    importance: 0.8,
  },
  {
    id: "cccc3333",
    category: "experience",
    content: "check renamed symbol after E0425",
    importance: 0.7,
  },
];

describe("/memory experience category (#1364)", () => {
  it("filters /memory list by experience and its alias", async () => {
    const request = async (method: string) => {
      assert.equal(method, "memoryList");
      return { memories, count: memories.length };
    };
    for (const arg of ["list experience", "list exp"]) {
      const lines = await run(arg, request);
      const joined = lines.join("\n");
      assert.match(joined, /\(1\)/);
      assert.match(joined, /check renamed symbol after E0425/);
      assert.doesNotMatch(joined, /project uses Rust/);
      assert.doesNotMatch(joined, /use JSONL/);
    }
    const all = (await run("list", request)).join("\n");
    assert.match(all, /\(3\)/);
    assert.match(all, /experience/);
  });

  it("accepts experience as the /memory add category", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const lines = await run(
      "add experience check the lockfile first",
      async (method, params) => {
        calls.push({ method, params });
        return {
          memory: {
            id: "dddd4444",
            content: "check the lockfile first",
            category: "experience",
          },
        };
      },
    );
    assert.deepEqual(calls, [
      {
        method: "memoryAdd",
        params: { content: "check the lockfile first", category: "experience" },
      },
    ]);
    assert.match(lines.join("\n"), /Memory added/);
  });

  it("rejects an unknown /memory list category filter", async () => {
    const lines = await run("list unknown", async () => ({
      memories,
      count: memories.length,
    }));
    assert.match(lines.join("\n"), /Usage: \/memory list/);
  });
});
