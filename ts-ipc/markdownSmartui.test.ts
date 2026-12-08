/**
 * Regression test for CLI thinking stream filtering (#898):
 * verifies chunked `thinking_chunk` deltas hold open smartui fences across
 * chunk boundaries instead of leaking raw JSON, and strips ANSI/OSC escapes.
 */
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { createThinkingStream } from "./markdownSmartui.js";

describe("createThinkingStream (#898)", () => {
  test("holds split smartui fences across chunks and flushes cleanly", () => {
    const out: string[] = [];
    const stream = createThinkingStream((chunk) => out.push(chunk));

    stream.push("Let's check:\n");
    stream.push("```smartui\n");
    stream.push('{"type":"metrics","items":[{"label":"PR","value":"6"}]}\n');
    stream.push("```\n");
    stream.push("Done\x1b[31m!");
    stream.flush();

    const joined = out.join("");
    assert.ok(joined.includes("Let's check:"));
    assert.ok(joined.includes("Done!"));
    assert.ok(!joined.includes("```smartui"), "fence marker must not leak");
    assert.ok(!joined.includes('"items"'), "raw smartui JSON must not leak");
    assert.ok(!joined.includes("\x1b"), "ANSI escapes must be sanitized");
  });

  test("flush converts an unterminated trailing smartui fence", () => {
    const out: string[] = [];
    const stream = createThinkingStream((chunk) => out.push(chunk));

    stream.push('Before\n```smartui\n{"type":"metrics"');
    assert.ok(!out.join("").includes('"metrics"'));
    stream.flush();

    const joined = out.join("");
    assert.ok(joined.includes("Before"));
    assert.ok(!joined.includes('"metrics"'));
  });
});
