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
import type { FindRpcClient } from "./gateway/commands/find.js";
import type { MeshRpcClient } from "./gateway/commands/mesh.js";
import type { ProjectsRpcClient } from "./gateway/commands/projects.js";

declare const target: IpcTarget;
declare const findClient: FindRpcClient;
declare const meshClient: MeshRpcClient;
declare const projectsClient: ProjectsRpcClient;

function driftPin(): void {
  // @ts-expect-error — switchModel.model is `string` in IpcMethodMap (#987)
  void target.request("switchModel", { model: 123 });
  // Positive control: correctly-typed params keep resolving keyed.
  void target.request("switchModel", { model: "x" });

  // Helper receivers are keyed-only too (#998): params drift through
  // /find, /mesh, and /projects must fail typecheck, not fall back to a
  // string-typed hatch on Pick<IpcClient, "request">.
  // @ts-expect-error — unifiedSearch.query is `string` in IpcMethodMap (#998)
  void findClient.request("unifiedSearch", { query: 123 });
  void findClient.request("unifiedSearch", { query: "x" });

  // @ts-expect-error — meshPair.endpoint is `string` in IpcMethodMap (#998)
  void meshClient.request("meshPair", { endpoint: 123 });
  void meshClient.request("meshPair", { endpoint: "host:7100" });

  // @ts-expect-error — projectsSwitch.id_prefix is `string` (#998)
  void projectsClient.request("projectsSwitch", { id_prefix: 123 });
  void projectsClient.request("projectsSwitch", { id_prefix: "x" });
}

test("IpcTarget params drift pin is type-only (#987)", () => {
  assert.equal(typeof driftPin, "function");
});
