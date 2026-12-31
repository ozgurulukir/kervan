/**
 * Regression tests for one-shot (`kervan -p`) mode (#422):
 * 1. `--json` must report failure whenever a terminal error event arrived,
 *    even if partial text was streamed first.
 * 2. Piped stdin must resolve on stream end (idle cutoff armed only AFTER the
 *    first chunk), never on a fixed wall-clock timer from process start.
 * 3. Permission requests must be denied by default; -y/--yes opts in.
 *
 * cli.ts runs main() at import time, so behavior is exercised by extracting
 * the pure function source and evaluating it against a fake `process`; the
 * rest is guarded by source checks (mirrors gateways/web/src/server.test.ts).
 */
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "fs";
import path from "path";
import { EventEmitter } from "events";
import { transformSync } from "esbuild";

const cliRoot = fs.existsSync(path.resolve("ts-ipc/cli.ts"))
  ? path.resolve("ts-ipc")
  : path.resolve(".");

// The CLI entry plus its extracted modules (issue #398): the contract
// assertions apply to the CLI program as a whole, wherever each helper
// lives. Files are filtered by existence so the suite stays green while
// extractions land incrementally.
const CLI_SOURCE_MODULES = [
  "cli.ts",
  "cli/spinner.ts",
  "cli/doctor.ts",
  "cli/globalRunners.ts",
  "cli/completions.ts",
  "cli/helpText.ts",
  "cli/oneShot.ts",
  "cli/voiceCommand.ts",
  "cli/pasteInput.ts",
  "cli/imageExtract.ts",
  "cli/daemonStartup.ts",
];

function readCliSource(): string {
  // Every listed module MUST exist (adversarial review of #398): the
  // silent existence filter let a typo'd or renamed path drop out of the
  // source pins without failing.
  for (const rel of CLI_SOURCE_MODULES) {
    const p = path.join(cliRoot, rel);
    assert.ok(
      fs.existsSync(p),
      `CLI source module '${rel}' listed in CLI_SOURCE_MODULES does not exist`,
    );
  }
  return CLI_SOURCE_MODULES.map((rel) =>
    fs.readFileSync(path.join(cliRoot, rel), "utf-8"),
  ).join("\n");
}

function extractFunction(source: string, signature: string): string {
  const escaped = signature.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = source.match(new RegExp(escaped + "[\\s\\S]*?\\n}"));
  assert.ok(match, `${signature} must exist in cli.ts`);
  return match[0];
}

/** Build readAllStdin against a fake stdin, with injectable deadlines. */
function loadReadAllStdin(
  idleMs: number,
  stderrWrites: string[],
  firstChunkMs = 60_000,
) {
  const fnSrc = extractFunction(
    readCliSource(),
    "async function readAllStdin(): Promise<StdinRead> {",
  );
  // cli.ts is TypeScript; strip the annotations before evaluating.
  const fnJs = transformSync(fnSrc, { loader: "ts" }).code;
  const factory = new Function(
    "process",
    "STDIN_IDLE_TIMEOUT_MS",
    "STDIN_FIRST_CHUNK_TIMEOUT_MS",
    `${fnJs}\nreturn readAllStdin;`,
  );
  const fakeStdin = new EventEmitter() as EventEmitter & {
    isTTY: boolean;
    setEncoding: () => void;
    resume: () => void;
  };
  fakeStdin.isTTY = false;
  fakeStdin.setEncoding = () => {};
  fakeStdin.resume = () => {};
  const fakeProcess = {
    stdin: fakeStdin,
    stderr: { write: (s: string) => stderrWrites.push(s) },
  };
  const readAllStdin = factory(
    fakeProcess,
    idleMs,
    firstChunkMs,
  ) as () => Promise<{ text: string; truncated: boolean }>;
  return { readAllStdin, fakeStdin };
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

describe("one-shot piped stdin (#422)", () => {
  test("resolves on stream end with the FULL input, even when data arrives slowly", async () => {
    const writes: string[] = [];
    const { readAllStdin, fakeStdin } = loadReadAllStdin(50, writes);
    const pending = readAllStdin();
    // The old defect resolved after 1.5s from process start, long before the
    // producer finished. Idle cutoff is only armed by the first chunk, so
    // waiting here without any data must NOT settle the promise.
    await sleep(120);
    fakeStdin.emit("data", "hello");
    // Reset on every chunk: a slow but flowing producer is never cut off
    // (gaps below the 50ms idle window).
    await sleep(20);
    fakeStdin.emit("data", " world");
    await sleep(20);
    fakeStdin.emit("end");
    assert.deepEqual(await pending, { text: "hello world", truncated: false });
    assert.deepEqual(writes, []);
  });

  test("idle cutoff fires only after data flowed, resolves partial with a loud warning", async () => {
    const writes: string[] = [];
    const { readAllStdin, fakeStdin } = loadReadAllStdin(50, writes);
    const pending = readAllStdin();
    await sleep(20);
    fakeStdin.emit("data", "partial");
    // No more chunks, no 'end': the cutoff resolves with what arrived.
    await sleep(100);
    const result = await Promise.race([
      pending,
      sleep(500).then(() => "<still pending>"),
    ]);
    assert.deepEqual(result, { text: "partial", truncated: true });
    assert.equal(writes.length, 1);
    assert.match(writes[0], /stdin idle/);
    assert.match(writes[0], /tail was discarded/);
  });

  test("stdin 'error' resolves with the partial data instead of hanging", async () => {
    const writes: string[] = [];
    const { readAllStdin, fakeStdin } = loadReadAllStdin(50, writes);
    const pending = readAllStdin();
    await sleep(20);
    fakeStdin.emit("data", "truncated");
    fakeStdin.emit("error", new Error("EIO: pipe broke"));
    assert.deepEqual(await pending, { text: "truncated", truncated: true });
    assert.match(writes.join("\n"), /stdin read error/);
  });

  test("a first-chunk deadline resolves a producer that never emits a byte", async () => {
    const writes: string[] = [];
    const { readAllStdin } = loadReadAllStdin(50, writes, 30);
    const pending = readAllStdin();
    // No 'data' ever arrives: the deadline armed at read start must settle it.
    const result = await Promise.race([
      pending,
      sleep(500).then(() => "<still pending>"),
    ]);
    assert.deepEqual(result, { text: "", truncated: true });
    assert.match(writes.join("\n"), /no data within/);
  });

  test("no bare wall-clock resolve exists in readAllStdin", () => {
    const fnSrc = extractFunction(
      readCliSource(),
      "async function readAllStdin(): Promise<StdinRead> {",
    );
    // `resolve` may only be called from the shared `finish` helper — never
    // directly from a timer, which would reintroduce the silent truncation.
    const resolveCalls = fnSrc.match(/resolve\(/g) ?? [];
    assert.equal(resolveCalls.length, 1);
    assert.doesNotMatch(fnSrc, /}, 1500\)/);
  });
});

describe("one-shot --json failure reporting (#422)", () => {
  test("a terminal error event fails the turn even when partial text was emitted", () => {
    const code = readCliSource();
    // The old `Boolean(lastError && !fullResponse)` reported success for a
    // turn that streamed text and THEN failed.
    assert.match(code, /const failed = Boolean\(lastError\);/);
    assert.doesNotMatch(code, /Boolean\(lastError && !fullResponse\)/);
    // #1511: the error event can still be queued behind a permission
    // handler awaiting the control channel — flush before reading it.
    assert.match(
      code,
      /await client\.flushNotifications\("stream\/event"\);[\s\S]*?const failed = Boolean\(lastError\);/,
    );
    // Partial text is preserved under its own field, never as `response`.
    assert.match(code, /emitJsonFailure\(/);
    assert.match(code, /partial_response: response/);
    assert.match(code, /process\.exitCode = failed \? 1 : 0;/);
  });
});

describe("one-shot permission gating (#422)", () => {
  test("permission requests fail closed without --yes", () => {
    const code = readCliSource();
    // -y/--yes is parsed and actually used now.
    assert.match(code, /args\.includes\("-y"\) \|\| args\.includes\("--yes"\)/);
    assert.match(code, /autoApprovePermissions/);
    assert.match(code, /decision: "deny"/);
    assert.match(code, /one-shot mode without --yes/);
  });

  test("help documents -y/--yes one-shot behavior", () => {
    const code = readCliSource();
    assert.match(code, /-y, --yes/);
    assert.match(code, /auto-approve permission requests/);
    assert.match(code, /every permission ask is denied/);
  });
});
