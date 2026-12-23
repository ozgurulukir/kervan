// #1308 item 3 — strict positive-int parsing for --context-window and the
// interactive prompt (re-prompt on invalid input).
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { Readable, Writable } from "node:stream";
import { parseOnboardArgs, promptContextWindow } from "./onboard.js";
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
