/**
 * Regression tests for the CLI output/failure contract (#552, #553).
 *
 * cli.ts runs main() at import time, so its helpers are exercised by extracting
 * their source and evaluating it against fake `process`/`client` objects — the
 * same technique used by cliOneShot.test.ts.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { transformSync } from "esbuild";
import { renderMarkdown } from "./markdownRenderer.js";
import { sanitizeTerminalText } from "./sanitize.js";
import { createSmartuiStreamFilter } from "./gateway/formatters/smartuiStream.js";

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
  "cli/oneShotStream.ts",
  "cli/voiceCommand.ts",
  "cli/pasteInput.ts",
  "cli/imageExtract.ts",
  "cli/daemonStartup.ts",
  "cli/streamView.ts",
  "cli/streamViewHandlers.ts",
  "cli/streamViewText.ts",
  "cli/streamViewTools.ts",
  "cli/streamViewTurns.ts",
  "cli/streamViewResult.ts",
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

const ESC = "\x1b";
const HOSTILE_SEQUENCES = [
  `${ESC}]52;c;c3RlYWwgbXkgZGF0YQ==\x07`, // OSC 52 clipboard write
  `${ESC}]8;;https://attacker.example\x07`, // OSC 8 hyperlink spoofing
  `${ESC}[2J`, // CSI screen erase
];

/** Evaluate executeOneShot with fakes so stream events can be driven directly. */
function loadExecuteOneShot() {
  const combined = readCliSource();
  const handlerSrc = extractFunction(
    combined,
    "async function handleOneShotStreamEvent(",
  );
  const fnSrc = extractFunction(combined, "async function executeOneShot(");
  const fnJs = transformSync(handlerSrc + "\n" + fnSrc, {
    loader: "ts",
  }).code;
  const stdout: string[] = [];
  const stderr: string[] = [];
  const logs: string[] = [];
  const exits: number[] = [];
  let streamHandler: ((params: any) => any) | null = null;

  const fakeClient = {
    async request() {
      return {};
    },
    onNotification(method: string, handler: (params: any) => any) {
      if (method === "stream/event") streamHandler = handler;
      return () => {};
    },
    async disconnect() {},
  };
  const fakeControl = { async close() {}, async request() {} };
  const fakeProcess = {
    stdout: {
      write: (s: string) => {
        stdout.push(s);
        return true;
      },
    },
    stderr: {
      write: (s: string) => {
        stderr.push(s);
        return true;
      },
      isTTY: false,
    },
    exit: (code: number) => {
      exits.push(code);
    },
  };
  const fakeConsole = {
    log: (...args: unknown[]) => logs.push(args.map(String).join(" ")),
    error: (...args: unknown[]) => stderr.push(args.map(String).join(" ")),
  };
  const factory = new Function(
    "process",
    "console",
    "sanitizeTerminalText",
    "FG_RED",
    "RESET",
    "DIM",
    "ONE_SHOT_INIT_TIMEOUT_MS",
    "ONE_SHOT_TURN_TIMEOUT_MS",
    "emitJsonFailure",
    "createSmartuiStreamFilter",
    "exitCodeFromToolResult",
    `${fnJs}\nreturn executeOneShot;`,
  );
  const run = factory(
    fakeProcess,
    fakeConsole,
    sanitizeTerminalText,
    "",
    "",
    "",
    60_000,
    1_800_000,
    (...args: unknown[]) => logs.push(JSON.stringify(args)),
    createSmartuiStreamFilter,
    () => null,
  ) as (
    client: unknown,
    initParams: unknown,
    control: unknown,
    prompt: string,
    jsonMode: boolean,
    autoApprove: boolean,
    stdinTruncated: boolean,
  ) => Promise<void>;

  return {
    stdout,
    stderr,
    logs,
    exits,
    async start(jsonMode = false) {
      const pending = run(
        fakeClient,
        {},
        fakeControl,
        "prompt",
        jsonMode,
        false,
        false,
      );
      // initialize resolves on a microtask; wait for the handler registration.
      await new Promise<void>((resolve) => setImmediate(resolve));
      return pending;
    },
    async emit(params: unknown) {
      assert.ok(streamHandler, "stream/event handler must be registered");
      await streamHandler!(params);
    },
  };
}

/** Evaluate emitJsonFailure against a fake console. */
function loadEmitJsonFailure() {
  const fnSrc = extractFunction(readCliSource(), "function emitJsonFailure(");
  const fnJs = transformSync(fnSrc, { loader: "ts" }).code;
  const logs: string[] = [];
  const stderr: string[] = [];
  const factory = new Function("console", `${fnJs}\nreturn emitJsonFailure;`);
  const emit = factory({
    log: (...args: unknown[]) => logs.push(args.map(String).join(" ")),
    error: (...args: unknown[]) => stderr.push(args.map(String).join(" ")),
  }) as (...args: unknown[]) => void;
  return { emit, logs, stderr };
}

describe("assistant output sanitization (#552)", () => {
  it("writes streamed assistant chunks to stdout inert", async () => {
    const h = loadExecuteOneShot();
    const pending = await h.start(false);
    for (const seq of HOSTILE_SEQUENCES) {
      await h.emit({ type: "assistant_chunk", content: `chunk-${seq}` });
      await h.emit({ type: "text_delta", text: `legacy-${seq}` });
    }
    await pending;

    const out = h.stdout.join("");
    for (const seq of HOSTILE_SEQUENCES) {
      assert.ok(
        !out.includes(seq),
        `raw sequence reached stdout: ${JSON.stringify(seq)}`,
      );
    }
    assert.ok(!out.includes(ESC), "no raw escape byte reaches stdout");
    assert.ok(
      out.includes("chunk-") && out.includes("legacy-"),
      "plain text still written",
    );
  });

  it("sanitizes accumulated text before the REPL renders it", () => {
    const code = readCliSource();
    const renderCalls =
      code.match(
        /renderMarkdownWithSmartui\(\s*sanitizeTerminalText\((?:state\.)?currentText\)/g,
      ) ?? [];
    assert.ok(
      renderCalls.length >= 2,
      `both renderMarkdownWithSmartui(currentText) call sites must sanitize first (found ${renderCalls.length})`,
    );

    const hostile = HOSTILE_SEQUENCES.join("");
    const rendered = renderMarkdown(sanitizeTerminalText(hostile));
    for (const seq of HOSTILE_SEQUENCES) {
      assert.ok(
        !rendered.includes(seq),
        `rendered output contains ${JSON.stringify(seq)}`,
      );
    }
    assert.ok(
      !rendered.includes(`${ESC}]`),
      "no OSC sequence survives rendering",
    );
    assert.ok(
      !rendered.includes(`${ESC}[2J`),
      "no screen-clear survives rendering",
    );

    // Sanitizing first must not disable the renderer's own SGR codes.
    const bold = renderMarkdown(sanitizeTerminalText("**bold**"));
    assert.ok(bold.includes("bold"));
    assert.match(bold, /\x1b\[/);
  });
});

describe("doctor exit verdict (#553)", () => {
  it("returns the verdict and exits non-zero when it is false", () => {
    const code = readCliSource();
    assert.match(
      code,
      /async function runDoctor\(withProbe = false\): Promise<boolean>/,
    );
    assert.match(code, /return allGood;/);
    assert.match(
      code,
      /process\.exit\(\(await runDoctor\(args\.includes\("--probe"\)\)\) \? 0 : 1\)/,
    );
  });
});

describe("--json failure envelope (#553)", () => {
  it("emits one stdout JSON document with a stable shape", () => {
    const h = loadEmitJsonFailure();
    h.emit("boom");
    h.emit({ code: "E", message: "bad" }, "partial", [{ name: "Tool" }], true);
    assert.equal(h.logs.length, 2);
    assert.deepEqual(h.stderr, []);

    const first = JSON.parse(h.logs[0]);
    assert.equal(first.success, false);
    assert.deepEqual(first.error, { message: "boom" });
    assert.deepEqual(Object.keys(first).sort(), [
      "error",
      "response",
      "success",
      "tools_used",
    ]);

    const second = JSON.parse(h.logs[1]);
    assert.equal(second.success, false);
    assert.deepEqual(second.error, { code: "E", message: "bad" });
    assert.equal(second.partial_response, "partial");
    assert.equal(second.response, "partial");
    assert.equal(second.stdin_truncated, true);
    assert.deepEqual(Object.keys(second).sort(), [
      "error",
      "partial_response",
      "response",
      "stdin_truncated",
      "success",
      "tools_used",
    ]);
  });

  it("routes every failure path through the helper on stdout", () => {
    const code = readCliSource();
    const uses = code.match(/emitJsonFailure\(/g) ?? [];
    assert.ok(uses.length >= 5, `expected >=5 uses, found ${uses.length}`);
    // No failure path writes a differently shaped JSON document to stderr.
    assert.doesNotMatch(code, /console\.error\(\s*JSON\.stringify/);
  });
});

describe("one-shot timeouts (#553)", () => {
  it("uses finite initialize and turn timeouts", () => {
    const code = readCliSource();
    assert.match(
      code,
      /client\.request\(\s*"initialize",\s*initParams,\s*ONE_SHOT_INIT_TIMEOUT_MS,?\s*\)/,
    );
    assert.match(code, /ONE_SHOT_TURN_TIMEOUT_MS,/);
    assert.doesNotMatch(code, /new IpcClient\(\{ requestTimeoutMs: 0 \}\)/);
    // The client CONSTRUCTOR default stays unset in interactive mode; every
    // interactive submit site passes the 30-minute turn ceiling explicitly
    // (#671 cli.ts:1418, #676/per-audit voiceCommand.ts). A
    // turn's timeout is not the liveness probe for a silent daemon.
    assert.match(
      code,
      /requestTimeoutMs:\s*isOneShot\s*\?\s*ONE_SHOT_TURN_TIMEOUT_MS\s*:\s*undefined/,
    );
  });

  it("lets piped stdout drain before exiting with a failure document", () => {
    const code = readCliSource();
    assert.match(code, /process\.exitCode = failed \? 1 : 0;/);
    assert.doesNotMatch(code, /process\.exit\(failed \? 1 : 0\)/);
  });
});

describe("fallback daemon selection (#554)", () => {
  it("selects the newest daemon instead of the first discovered", () => {
    const code = readCliSource();
    assert.match(code, /selectNewestDaemon\(daemons\) \?\? daemons\[0\]/);
    assert.doesNotMatch(code, /const daemon = daemons\[0\];/);
  });
});

/**
 * #712: a refused core binary must reach the operator as the refusal itself.
 *
 * The defect was not the refusal — `verifyCoreBinary` has refused
 * group-writable binaries for a long time — but that `cli.ts` swallowed the
 * resolution error and passed the bare name `"kervan-core"` to the spawn
 * helpers, which re-verified that cwd-relative name and reported a *missing*
 * binary. So the assertions here are about the call sites: every helper that
 * spawns the core binary receives `requireCoreBinary(core)`, and no bare-name
 * fallback survives in the entry module.
 */
describe("core-binary spawn sites pass the refusal through (#712)", () => {
  const SPAWN_HELPERS = [
    "runSkillsCommand",
    "runTrustCommand",
    "startNewDaemon",
  ] as const;

  /** cli.ts with comments removed, so a comment cannot satisfy an assertion. */
  function stripComments(source: string): string {
    return source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
  }

  const entry = stripComments(
    fs.readFileSync(path.join(cliRoot, "cli.ts"), "utf-8"),
  );

  for (const helper of SPAWN_HELPERS) {
    it(`passes requireCoreBinary(core) to ${helper}`, () => {
      const calls = [...entry.matchAll(new RegExp(`\\b${helper}\\(`, "g"))];
      assert.ok(calls.length > 0, `${helper} must be called from cli.ts`);
      for (const call of calls) {
        const args = entry.slice(call.index ?? 0, (call.index ?? 0) + 160);
        assert.match(
          args,
          /requireCoreBinary\(core\)/,
          `${helper}(...) must receive requireCoreBinary(core): a substituted path reports a refusal as "not found"`,
        );
      }
    });
  }

  it("keeps no bare-name or `||` fallback for the binary path", () => {
    assert.doesNotMatch(entry, /binaryPath\s*=/);
    assert.doesNotMatch(entry, /\.path\s*\|\|/);
    assert.doesNotMatch(entry, /selectCoreBinary\(\)\.error\s*\?\s*""/);
  });

  it("resolves once into the `core` selection, with no fallback vehicle", () => {
    // The round-1 defect renamed rather than removed would pass the call-site
    // pins above: `let core = { path: "kervan-core", … }` then a swallowed
    // re-assignment. Both nets below are name- and shape-independent.
    assert.match(entry, /const core = selectCoreBinary\(\);/);
    assert.doesNotMatch(entry, /["'`]kervan-core["'`]/);
  });
});
