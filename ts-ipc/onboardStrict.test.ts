// #1308 item 3 — strict positive-int parsing for --context-window and the
// interactive prompt (re-prompt on invalid input).
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { Readable, Writable } from "node:stream";
import {
  OnboardEofError,
  parseOnboardArgs,
  promptContextWindow,
  question,
  runOnboard,
} from "./onboard.js";
import { parsePositiveInt } from "./cli/flagParser.js";

describe("parsePositiveInt (#1308) — shared strict parser", () => {
  it("accepts plain decimal digits", () => {
    assert.equal(parsePositiveInt("5"), 5);
    assert.equal(parsePositiveInt("1000000"), 1_000_000);
  });

  it("rejects exponent, decimal point, sign, and other forms", () => {
    for (const bad of [
      "1e6",
      "100.0",
      "+5",
      "-5",
      "0",
      " 5",
      "5 ",
      "",
      "abc",
    ]) {
      assert.equal(parsePositiveInt(bad), null, bad);
    }
  });
});

describe("onboard --context-window strict parse (#1308)", () => {
  for (const bad of ["1e6", "100.0", "+5"]) {
    it(`rejects ${bad}`, () => {
      const r = parseOnboardArgs(["--context-window", bad]);
      assert.match(
        r.error ?? "",
        new RegExp(
          `--context-window must be a positive integer \\(got: ${bad.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\)`,
        ),
      );
      assert.equal(r.options.contextWindow, undefined);
    });
  }

  it("accepts a plain integer", () => {
    const r = parseOnboardArgs(["--context-window", "131072"]);
    assert.equal(r.error, undefined);
    assert.equal(r.options.contextWindow, 131072);
  });
});

describe("promptContextWindow re-prompts on invalid input (#1308)", () => {
  it("re-prompts until a strict positive integer is entered", async () => {
    const input = Readable.from(["100.0\n", "1e6\n", "65536\n"]);
    const chunks: string[] = [];
    const output = new Writable({
      write(chunk, _enc, cb) {
        chunks.push(String(chunk));
        cb();
      },
    });
    // Re-prompt warnings go to console.log, not the injected stream.
    const logged: string[] = [];
    const origLog = console.log;
    console.log = (...a: unknown[]) => {
      logged.push(a.join(" "));
    };
    let n: number;
    try {
      n = await promptContextWindow(32768, { input, output });
    } finally {
      console.log = origLog;
    }
    assert.equal(n, 65536);
    const warnings = logged.filter((l) => l.includes("positive integer"));
    assert.equal(warnings.length, 2);
    // question() re-asked three times on the injected stream.
    const asks = chunks.join("").match(/Context window \(tokens\)/g) ?? [];
    assert.equal(asks.length, 3);
  });

  it("EOF after an invalid answer rejects instead of hanging (#1311 N2)", async () => {
    // One invalid line, then EOF: the re-prompt's readline never answers,
    // so the prompt must fail loudly (close hook) rather than spin forever.
    const input = Readable.from(["100.0\n"]);
    const output = new Writable({
      write(_c, _e, cb) {
        cb();
      },
    });
    const logged: string[] = [];
    const origLog = console.log;
    console.log = (...a: unknown[]) => {
      logged.push(a.join(" "));
    };
    let timer: NodeJS.Timeout | undefined;
    try {
      const raced = await Promise.race([
        promptContextWindow(32768, { input, output }).then(
          (n) => ({ kind: "resolved" as const, n }),
          (e: unknown) => ({ kind: "rejected" as const, e }),
        ),
        new Promise<{ kind: "timeout" }>((res) => {
          timer = setTimeout(() => res({ kind: "timeout" }), 2000);
        }),
      ]);
      assert.equal(raced.kind, "rejected");
      if (raced.kind === "rejected") {
        assert.match(String(raced.e), /EOF|Input closed/);
      }
    } finally {
      console.log = origLog;
      if (timer) clearTimeout(timer);
    }
  });

  it("empty Enter accepts the default", async () => {
    const input = Readable.from(["\n"]);
    const output = new Writable({
      write(_c, _e, cb) {
        cb();
      },
    });
    const n = await promptContextWindow(32768, { input, output });
    assert.equal(n, 32768);
  });
});

describe("OnboardEofError (#1318)", () => {
  it("question() rejects with OnboardEofError on already-ended input", async () => {
    const input = Readable.from([]);
    input.resume();
    await new Promise((r) => input.once("end", r));
    const output = new Writable({
      write(_c, _e, cb) {
        cb();
      },
    });
    await assert.rejects(
      () => question("Model", "default", { input, output }),
      (err: unknown) =>
        err instanceof OnboardEofError && /EOF|Input closed/.test(err.message),
    );
  });

  it("runOnboard prints a friendly line and returns 1 when interactive wizard hits EOF", async () => {
    const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-onboard-"));
    const origHome = process.env.KERVAN_HOME;
    const origInTty = process.stdin.isTTY;
    const origOutTty = process.stdout.isTTY;
    const origErr = console.error;
    const origLog = console.log;
    const errors: string[] = [];
    process.env.KERVAN_HOME = tmpHome;
    Object.defineProperty(process.stdin, "isTTY", {
      value: true,
      configurable: true,
    });
    Object.defineProperty(process.stdout, "isTTY", {
      value: true,
      configurable: true,
    });
    console.error = (...a: unknown[]) => {
      errors.push(a.join(" "));
    };
    console.log = () => {};
    // Force an already-ended stdin check inside question().
    const origEnded = Object.getOwnPropertyDescriptor(
      process.stdin,
      "readableEnded",
    );
    Object.defineProperty(process.stdin, "readableEnded", {
      value: true,
      configurable: true,
    });
    try {
      const code = await runOnboard([]);
      assert.equal(code, 1);
      assert.ok(
        errors.some((l) => /Input closed/.test(l) && /kervan init/.test(l)),
        `expected friendly EOF message, got: ${JSON.stringify(errors)}`,
      );
      assert.ok(
        errors.every((l) => !/\n\s+at\s+/.test(l)),
        `expected no stack trace, got: ${JSON.stringify(errors)}`,
      );
    } finally {
      console.error = origErr;
      console.log = origLog;
      if (origHome === undefined) {
        delete process.env.KERVAN_HOME;
      } else {
        process.env.KERVAN_HOME = origHome;
      }
      fs.rmSync(tmpHome, { recursive: true, force: true });
      Object.defineProperty(process.stdin, "isTTY", {
        value: origInTty,
        configurable: true,
      });
      Object.defineProperty(process.stdout, "isTTY", {
        value: origOutTty,
        configurable: true,
      });
      if (origEnded) {
        Object.defineProperty(process.stdin, "readableEnded", origEnded);
      } else {
        delete (process.stdin as { readableEnded?: boolean }).readableEnded;
      }
    }
  });
});
