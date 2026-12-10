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
import type { CatalogRpcClient } from "./gateway/commands/catalog.js";
import type { CatalogRpcClient as CatalogDetailRpcClient } from "./gateway/commands/catalogDetail.js";
import type { CronRpcClient } from "./gateway/commands/cron.js";
import type { MemoryRpcClient } from "./gateway/commands/memory.js";
import type { SessionRpcClient } from "./gateway/commands/session.js";
import type { SpecRpcClient } from "./gateway/commands/spec.js";
import type { TaskRpcClient } from "./gateway/commands/tasks.js";
import type { TeamRpcClient } from "./gateway/commands/team.js";
import type { TrustRpcClient } from "./gateway/commands/trust.js";
import type { WakeRpcClient } from "./gateway/commands/wake.js";
import type { PermissionRpcTarget } from "./gateway/permissionBridge.js";

declare const target: IpcTarget;
declare const findClient: FindRpcClient;
declare const meshClient: MeshRpcClient;
declare const projectsClient: ProjectsRpcClient;
declare const catalogClient: CatalogRpcClient;
declare const catalogDetailClient: CatalogDetailRpcClient;
declare const cronClient: CronRpcClient;
declare const memoryClient: MemoryRpcClient;
declare const sessionClient: SessionRpcClient;
declare const specClient: SpecRpcClient;
declare const taskClient: TaskRpcClient;
declare const teamClient: TeamRpcClient;
declare const trustClient: TrustRpcClient;
declare const wakeClient: WakeRpcClient;
declare const permissionTarget: PermissionRpcTarget;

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

  // Remaining gateway helpers migrated to IpcTarget (#1005): one
  // wrong-params pin per helper, same pattern as #998 above.
  // @ts-expect-error — catalogQuery.query is `string` (#1005)
  void catalogClient.request("catalogQuery", { query: 123 });
  void catalogClient.request("catalogQuery", { query: "x" });

  // @ts-expect-error — catalogGet.urn_or_path is `string` (#1005)
  void catalogDetailClient.request("catalogGet", { urn_or_path: 123 });
  void catalogDetailClient.request("catalogGet", { urn_or_path: "urn:x" });

  // @ts-expect-error — cronAdd.name is `string` (#1005)
  void cronClient.request("cronAdd", { name: 123, schedule: "x", prompt: "y" });
  void cronClient.request("cronAdd", { name: "n", schedule: "x", prompt: "y" });

  // @ts-expect-error — memoryAdd.content is `string` (#1005)
  void memoryClient.request("memoryAdd", { content: 123 });
  void memoryClient.request("memoryAdd", { content: "x" });

  // Every session helper method takes void params, so the pin is the
  // method name itself: a keyed-only target rejects unknown names (#1005).
  // @ts-expect-error — "session.inf0" is not an IpcMethodName (#1005)
  void sessionClient.request("session.inf0");
  void sessionClient.request("session.info");

  // @ts-expect-error — specShow.feature_name is `string` (#1005)
  void specClient.request("specShow", { feature_name: 123 });
  void specClient.request("specShow", { feature_name: "x" });

  // @ts-expect-error — taskStatus.task_id is `string` (#1005)
  void taskClient.request("taskStatus", { task_id: 123 });
  void taskClient.request("taskStatus", { task_id: "x" });

  // @ts-expect-error — teamStatus.team_id is `string` (#1005)
  void teamClient.request("teamStatus", { team_id: 123 });
  void teamClient.request("teamStatus", { team_id: "x" });

  // @ts-expect-error — trust.add.path is `string` (#1005)
  void trustClient.request("trust.add", { path: 123 });
  void trustClient.request("trust.add", { path: "/tmp" });

  // @ts-expect-error — wakeRemove.id is `string` (#1005)
  void wakeClient.request("wakeRemove", { id: 123 });
  void wakeClient.request("wakeRemove", { id: "x" });

  // Permission bridge target is keyed-narrow (#1005). The bad params go
  // through a variable so the error lands on the directive's next line
  // regardless of how prettier wraps the object literal.
  const badPermissionParams = { tool_use_id: 123, decision: "allow" };
  // @ts-expect-error — permissionResponse.tool_use_id is `string` (#1005)
  void permissionTarget.request("permissionResponse", badPermissionParams);
  void permissionTarget.request("permissionResponse", {
    tool_use_id: "x",
    decision: "allow",
  });
}

test("IpcTarget params drift pin is type-only (#987)", () => {
  assert.equal(typeof driftPin, "function");
});
