import { strict as assert } from "node:assert";
import test from "node:test";
import { processAlive } from "./daemonMeta.js";

/** A kill probe that fails with the given libuv errno code. */
function killThrowing(code: string): (pid: number, signal?: number) => void {
  return () => {
    const err = new Error(`kill ${code}`) as NodeJS.ErrnoException;
    err.code = code;
    throw err;
  };
}

test("processAlive: a live pid answers the zero-signal probe", () => {
  assert.equal(processAlive(process.pid), true);
});

test("processAlive: ESRCH (no such process) is dead", () => {
  assert.equal(processAlive(999_999_999, killThrowing("ESRCH")), false);
});

test("processAlive: EPERM (alive but unsignalable) is alive (#915)", () => {
  // A SYSTEM-owned service daemon discovered by a non-elevated client gets
  // exactly this code; reading it as dead hid the live daemon from
  // discovery and made the CLI spawn a doomed engine.
  assert.equal(processAlive(999_999_999, killThrowing("EPERM")), true);
});

test("processAlive: a pid Node refuses to probe reads as dead", () => {
  // Beyond-int32 pids fail argument validation (ERR_INVALID_ARG_TYPE)
  // before any syscall; such a pid names no process, so dead is the honest
  // answer — EPERM is the ONLY failure that leans alive.
  assert.equal(processAlive(99_999_999_999_999), false);
});

test("processAlive: a real dead pid reports dead through the real kill", () => {
  assert.equal(processAlive(999_999_999), false);
});
