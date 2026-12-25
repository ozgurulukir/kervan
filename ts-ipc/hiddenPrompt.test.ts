// #1330 — hiddenQuestion() must handle stdin EOF like question() does:
// fail loudly with OnboardEofError instead of hanging, and restore raw mode.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { PassThrough, Readable, Writable } from "node:stream";
import { hiddenQuestion, OnboardEofError } from "./hiddenPrompt.js";

function sink(): Writable {
  return new Writable({
    write(_c, _e, cb) {
      cb();
    },
  });
}

function ttyStdin(): EventEmitter & {
  isTTY: boolean;
  isRaw: boolean;
  rawCalls: boolean[];
  paused: number;
  resumed: number;
  setRawMode: (mode: boolean) => void;
  pause: () => void;
  resume: () => void;
  readableEnded: boolean;
  destroyed: boolean;
  keypressListeners: () => number;
} {
  const stdin = new EventEmitter() as EventEmitter & {
    isTTY: boolean;
    isRaw: boolean;
    rawCalls: boolean[];
    paused: number;
    resumed: number;
    setRawMode: (mode: boolean) => void;
    pause: () => void;
    resume: () => void;
    readableEnded: boolean;
    destroyed: boolean;
    keypressListeners: () => number;
  };
  stdin.isTTY = true;
  stdin.isRaw = false;
  stdin.rawCalls = [];
  stdin.paused = 0;
  stdin.resumed = 0;
  stdin.readableEnded = false;
  stdin.destroyed = false;
  stdin.setRawMode = (mode: boolean) => {
    stdin.rawCalls.push(mode);
    stdin.isRaw = mode;
  };
  stdin.pause = () => {
    stdin.paused += 1;
  };
  stdin.resume = () => {
    stdin.resumed += 1;
  };
  stdin.keypressListeners = () => stdin.listenerCount("keypress");
  return stdin;
}

describe("hiddenQuestion EOF handling (#1330)", () => {
  it("rejects with OnboardEofError on an already-ended non-TTY stream", async () => {
    const input = Readable.from([]);
    input.resume();
    await new Promise((r) => input.once("end", r));
    await assert.rejects(
      () => hiddenQuestion("API key", { input, output: sink() }),
      (err: unknown) =>
        err instanceof OnboardEofError && /EOF|Input closed/.test(err.message),
    );
  });

  it("rejects with OnboardEofError when a non-TTY stream ends before a line", async () => {
    const input = new PassThrough();
    const pending = hiddenQuestion("API key", { input, output: sink() });
    input.end();
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
  });

  it("rejects with OnboardEofError when a non-TTY pipe is destroyed without end", async () => {
    const input = new PassThrough();
    const pending = hiddenQuestion("API key", { input, output: sink() });
    input.destroy();
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
    assert.equal(input.listenerCount("end"), 0);
    assert.equal(input.listenerCount("close"), 0);
    assert.equal(input.listenerCount("error"), 0);
  });

  it("rejects with OnboardEofError when a non-TTY stream errors", async () => {
    const input = new PassThrough();
    const pending = hiddenQuestion("API key", { input, output: sink() });
    input.destroy(new Error("EIO"));
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
    assert.equal(input.listenerCount("end"), 0);
    assert.equal(input.listenerCount("close"), 0);
    assert.equal(input.listenerCount("error"), 0);
  });

  it("rejects an already-ended stream without attaching any listener", async () => {
    const boom = () => {
      throw new Error("must not touch an already-ended stream");
    };
    const input = {
      readableEnded: true,
      on: boom,
      once: boom,
      removeListener: boom,
    } as unknown as NodeJS.ReadableStream;
    await assert.rejects(
      () => hiddenQuestion("API key", { input, output: sink() }),
      (err: unknown) => err instanceof OnboardEofError,
    );
  });

  it("resolves a trimmed line on the non-TTY path", async () => {
    const input = new PassThrough();
    const pending = hiddenQuestion("API key", { input, output: sink() });
    input.write("  sk-test-123  \n");
    assert.equal(await pending, "sk-test-123");
    assert.equal(input.listenerCount("end"), 0);
    assert.equal(input.listenerCount("close"), 0);
    assert.equal(input.listenerCount("error"), 0);
  });

  it("restores raw mode and rejects with OnboardEofError on TTY end", async () => {
    const stdin = ttyStdin();
    const pending = hiddenQuestion("API key", {
      input: stdin as unknown as NodeJS.ReadableStream,
      output: sink(),
    });
    assert.deepEqual(stdin.rawCalls, [true]);
    assert.ok(stdin.resumed >= 1);
    stdin.emit("end");
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
    assert.deepEqual(stdin.rawCalls, [true, false], "raw mode restored");
    assert.ok(stdin.paused >= 1);
    assert.equal(stdin.keypressListeners(), 0);
    assert.equal(stdin.listenerCount("end"), 0);
    assert.equal(stdin.listenerCount("close"), 0);
    assert.equal(stdin.listenerCount("error"), 0);
  });

  it("restores raw mode and rejects with OnboardEofError on TTY error", async () => {
    const stdin = ttyStdin();
    const pending = hiddenQuestion("API key", {
      input: stdin as unknown as NodeJS.ReadableStream,
      output: sink(),
    });
    stdin.emit("error", new Error("EIO"));
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
    assert.deepEqual(stdin.rawCalls, [true, false]);
    assert.ok(stdin.paused >= 1);
    assert.equal(stdin.keypressListeners(), 0);
    assert.equal(stdin.listenerCount("end"), 0);
    assert.equal(stdin.listenerCount("close"), 0);
    assert.equal(stdin.listenerCount("error"), 0);
  });

  it("treats Ctrl-D in raw mode as EOF and restores raw mode", async () => {
    const stdin = ttyStdin();
    const pending = hiddenQuestion("API key", {
      input: stdin as unknown as NodeJS.ReadableStream,
      output: sink(),
    });
    stdin.emit("keypress", "\u0004", {
      name: "d",
      ctrl: true,
      sequence: "\u0004",
    });
    await assert.rejects(
      () => pending,
      (err: unknown) => err instanceof OnboardEofError,
    );
    stdin.emit("end");
    assert.deepEqual(stdin.rawCalls, [true, false]);
    assert.ok(stdin.paused >= 1);
    assert.equal(stdin.keypressListeners(), 0);
    assert.equal(stdin.listenerCount("end"), 0);
    assert.equal(stdin.listenerCount("close"), 0);
    assert.equal(stdin.listenerCount("error"), 0);
  });

  it("resolves typed characters on Enter in TTY raw mode and restores raw", async () => {
    const stdin = ttyStdin();
    const pending = hiddenQuestion("API key", {
      input: stdin as unknown as NodeJS.ReadableStream,
      output: sink(),
    });
    for (const ch of "abc") {
      stdin.emit("keypress", ch, { name: ch, sequence: ch });
    }
    stdin.emit("keypress", "\r", { name: "return", sequence: "\r" });
    assert.equal(await pending, "abc");
    assert.deepEqual(stdin.rawCalls, [true, false]);
    assert.ok(stdin.paused >= 1);
    assert.equal(stdin.keypressListeners(), 0);
    assert.equal(stdin.listenerCount("end"), 0);
    assert.equal(stdin.listenerCount("close"), 0);
    assert.equal(stdin.listenerCount("error"), 0);
  });
});
