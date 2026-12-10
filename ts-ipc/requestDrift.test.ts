/**
 * Type-level pin for `IpcTarget` params drift (#987).
 *
 * `IpcTarget.request` is keyed-only: a wrongly-typed params object must
 * fail typecheck instead of falling back to a string-typed escape hatch.
 * The `@ts-expect-error` below is the pin — if an escape hatch ever
 * returns, tsc fails with "Unused '@ts-expect-error' directive". This
 * file lives at the ts-ipc root (not `gateway/`) because the package
 * tsconfig includes `*.ts` here; gateway test files are outside the
 * typecheck program and the directive would be inert. `driftPin` is
 * never invoked — the pin is purely type-level.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import type { IpcTarget } from "./gateway/commandBridge.js";

declare const target: IpcTarget;

function driftPin(): void {
  // @ts-expect-error — switchModel.model is `string` in IpcMethodMap (#987)
  void target.request("switchModel", { model: 123 });
  // Positive control: correctly-typed params keep resolving keyed.
  void target.request("switchModel", { model: "x" });
}

test("IpcTarget params drift pin is type-only (#987)", () => {
  assert.equal(typeof driftPin, "function");
});
