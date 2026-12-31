import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { handleGatewayMesh } from "./commands/mesh.js";

const fmt = { bold: (s: string) => s, code: (s: string) => `\`${s}\`` };
const errors = (prefix: string, detail: string) => `${prefix}: ${detail}`;

function client(calls: Array<{ method: string; params?: unknown }>) {
  return {
    async request(method: string, params?: unknown) {
      calls.push({ method, params });
      if (method === "meshStatus") return { alias: "me", node_urn: "urn:me" };
      if (method === "meshRemovePeer") return { peer: { alias: "laptop" } };
      return {};
    },
  } as any;
}

describe("/mesh gateway parity (#865)", () => {
  test("remove and unpair call meshRemovePeer", async () => {
    for (const command of ["remove", "unpair"]) {
      const calls: Array<{ method: string; params?: unknown }> = [];
      const out = await handleGatewayMesh(
        `${command} laptop`,
        client(calls),
        fmt,
        errors,
      );
      assert.match(out, /Peer removed/);
      assert.deepEqual(calls, [
        { method: "meshRemovePeer", params: { identifier: "laptop" } },
      ]);
    }
  });

  test("set-tier changes the tier through meshSetTier", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const out = await handleGatewayMesh(
      "set-tier laptop admin",
      client(calls),
      fmt,
      errors,
    );
    assert.match(out, /admin/);
    assert.deepEqual(calls, [
      {
        method: "meshSetTier",
        params: { identifier: "laptop", tier: "admin" },
      },
    ]);
  });

  test("a flag before the id never becomes the target id", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayMesh(
      "approve --tier admin laptop",
      client(calls),
      fmt,
      errors,
    );
    assert.deepEqual(calls, [
      {
        method: "meshApproveConsent",
        params: { node_id: "laptop", tier: "admin" },
      },
    ]);
  });

  test("peers delegates approved/blocked and tier filtering to the daemon", async () => {
    for (const [args, expected] of [
      ["peers --approved", { filter: "approved" }],
      ["peers --blocked", { filter: "blocked" }],
      ["peers --tier admin", { tier: "admin" }],
    ] as const) {
      const calls: Array<{ method: string; params?: unknown }> = [];
      await handleGatewayMesh(args, client(calls), fmt, errors);
      assert.deepEqual(calls, [{ method: "meshPeers", params: expected }]);
    }
  });

  test("unblock accepts --tier as well as the positional form", async () => {
    for (const [args, tier] of [
      ["unblock laptop --tier admin", "admin"],
      ["unblock laptop director", "director"],
      ["unblock laptop", "worker"],
    ]) {
      const calls: Array<{ method: string; params?: unknown }> = [];
      await handleGatewayMesh(args, client(calls), fmt, errors);
      assert.deepEqual(calls, [
        { method: "meshUnblock", params: { identifier: "laptop", tier } },
      ]);
    }
  });

  test("the usage string lists remove and set-tier", async () => {
    const out = await handleGatewayMesh("nope", client([]), fmt, errors);
    assert.match(out, /remove/);
    assert.match(out, /set-tier/);
    assert.match(out, /set-projects/);
  });

  test("approve --projects and set-projects pass project scoping (#918)", async () => {
    const calls1: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayMesh(
      "approve --tier worker --projects repo-a,repo-b laptop",
      client(calls1),
      fmt,
      errors,
    );
    assert.deepEqual(calls1, [
      {
        method: "meshApproveConsent",
        params: {
          node_id: "laptop",
          tier: "worker",
          projects: ["repo-a", "repo-b"],
        },
      },
    ]);

    const calls2: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayMesh(
      "set-projects laptop *",
      client(calls2),
      fmt,
      errors,
    );
    assert.deepEqual(calls2, [
      {
        method: "meshSetProjects",
        params: { identifier: "laptop", projects: ["*"] },
      },
    ]);

    const calls3: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayMesh(
      "set-projects laptop --clear",
      client(calls3),
      fmt,
      errors,
    );
    assert.deepEqual(calls3, [
      {
        method: "meshSetProjects",
        params: { identifier: "laptop", projects: [] },
      },
    ]);

    const calls4: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayMesh(
      "approve --projects admin laptop",
      client(calls4),
      fmt,
      errors,
    );
    assert.deepEqual(calls4, [
      {
        method: "meshApproveConsent",
        params: { node_id: "laptop", tier: "worker", projects: ["admin"] },
      },
    ]);
  });

  test("approve/reject echo sanitizes the peer tool_name (#1520)", async () => {
    const hostile = {
      async request(_method: string) {
        return {
          tool_consent: {
            tool_name: "Bash\u001b]52;c;AAAA\u0007\u001b[2J\u202e\u200b",
            originating_node_id: "node-1",
            risk_tier: "high",
            command_summary: "",
            request_id: "req-1",
          },
        };
      },
    } as any;
    for (const [args, label] of [
      ["approve node-1", "Consent granted"],
      ["reject node-1", "Consent denied"],
    ] as const) {
      const out = await handleGatewayMesh(args, hostile, fmt, errors);
      assert.match(out, new RegExp(label));
      assert.doesNotMatch(out, /\u001b|\u202e|\u200b|]52/);
      assert.match(out, /Bash/);
    }
  });

  test("pair JSON fallback outcome is sanitized (#1011)", async () => {
    const evilClient = {
      async request(method: string) {
        assert.equal(method, "meshPair");
        return {
          status: "failed",
          peer: { alias: "bad\u202e\u200bnode" },
        };
      },
    } as any;
    const out = await handleGatewayMesh(
      "pair 192.0.2.50:7100",
      evilClient,
      fmt,
      errors,
    );
    assert.match(out, /Pairing outcome:/);
    assert.ok(!out.includes("\u202e"), out);
    assert.ok(!out.includes("\u200b"), out);
    assert.match(out, /badnode/);
  });
});
