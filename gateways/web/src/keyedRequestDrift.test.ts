/**
 * Type-level pins for the web gateway's keyed-only request surfaces
 * (#1014 follow-up).
 *
 * `ConnectionIpc` and the narrow single-purpose targets are keyed-only:
 * a wrongly-typed params object must fail typecheck instead of falling
 * back to a string-typed escape hatch. The `@ts-expect-error` lines are
 * the pins — if a string overload ever returns, tsc fails with "Unused
 * '@ts-expect-error' directive". This file lives in `src/` because the
 * web tsconfig includes it, so `npm run typecheck -w kervan-web` runs
 * the pins. `driftPin` is never invoked — the pin is purely type-level.
 * Same pattern as `ts-ipc/requestDrift.test.ts` (#987/#998/#1005).
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import type { ConnectionIpc } from "./server.js";
import type { TurnBusyClient } from "./orphanTurn.js";
import type { TrustGrantIpc } from "./trustGrant.js";
import type { FormIpcTarget } from "./formChannel.js";

declare const connectionIpc: ConnectionIpc;
declare const turnBusyClient: TurnBusyClient;
declare const trustGrantIpc: TrustGrantIpc;
declare const formIpcTarget: FormIpcTarget;

function driftPin(): void {
  // ConnectionIpc is keyed-only: compact takes void params, so an
  // object argument must error instead of reaching a string overload.
  const badCompactParams = { bogus: 1 };
  // @ts-expect-error — compact params are `void` in IpcMethodMap (#1014)
  void connectionIpc.request("compact", badCompactParams);
  void connectionIpc.request("compact", undefined, 0);

  // @ts-expect-error — "session.inf0" is not an IpcMethodName (#1014)
  void connectionIpc.request("session.inf0");

  // @ts-expect-error — trust.add.path is `string` in IpcMethodMap (#1014)
  void trustGrantIpc.request("trust.add", { path: 123 });
  void trustGrantIpc.request("trust.add", { path: "/tmp" });

  // TurnBusyClient sends only session.info with void params.
  const badSessionParams = { bogus: 1 };
  // @ts-expect-error — session.info params are `void` (#1014)
  void turnBusyClient.request("session.info", badSessionParams);
  void turnBusyClient.request("session.info");

  // FormIpcTarget sends only submitMessage; attachments is `unknown[]`.
  const badFormParams = { prompt: "x", attachments: "nope" };
  // @ts-expect-error — submitMessage.attachments is `unknown[]` (#1014)
  void formIpcTarget.request("submitMessage", badFormParams);
  void formIpcTarget.request("submitMessage", { prompt: "x" });
}

test("web keyed request surfaces reject params drift at typecheck (#1014)", () => {
  assert.equal(typeof driftPin, "function");
});
