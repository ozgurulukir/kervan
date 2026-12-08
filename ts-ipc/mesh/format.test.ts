import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  findDiscoveredPeer,
  formatAllowedProjects,
  formatMeshPeersMarkdown,
  formatMeshPendingMarkdown,
  formatMeshScanMarkdown,
  normalizeMeshDiscovered,
  normalizeMeshPeers,
  normalizeMeshPending,
  normalizeMeshRejections,
  resolveDiscoveredEndpoint,
} from "./format.js";

describe("mesh/format", () => {
  test("normalizes array and envelope responses", () => {
    const peer = {
      node_id: "n1",
      node_urn: "urn:kervan:node:1",
      alias: "alpha",
      trust_tier: "worker",
      endpoints: ["127.0.0.1:7100"],
    };
    assert.deepEqual(normalizeMeshPeers([peer]), [peer]);
    assert.deepEqual(normalizeMeshPeers({ peers: [peer] }), [peer]);

    const disc = {
      alias: "beta",
      node_id: "n2",
      node_urn: "urn:kervan:node:2",
      endpoints: ["10.0.0.2:7100"],
    };
    assert.deepEqual(normalizeMeshDiscovered([disc]), [disc]);
    assert.deepEqual(normalizeMeshDiscovered({ discovered: [disc] }), [disc]);
    assert.equal(resolveDiscoveredEndpoint(disc), "10.0.0.2:7100");
    assert.equal(findDiscoveredPeer([disc], "BETA")?.node_id, "n2");

    const pend = {
      candidate_peer: {
        alias: "gamma",
        node_urn: "urn:kervan:node:3",
        node_id: "n3",
      },
      sas_code: "123456",
      remote_addr: "10.0.0.3:7100",
    };
    assert.deepEqual(normalizeMeshPending([pend]), [pend]);
    assert.deepEqual(normalizeMeshPending({ pending: [pend] }), [pend]);
  });

  test("formats peers, scan, and pending markdown", () => {
    const code = (s: string) => `\`${s}\``;
    assert.match(formatMeshPeersMarkdown([], code), /No mesh peers/);
    assert.match(formatMeshScanMarkdown([], code), /No active peers/);
    assert.match(formatMeshPendingMarkdown([]), /No pending peers/);
  });

  test("empty allowed_projects prints deny-all rather than wildcard (#918)", () => {
    const code = (s: string) => `\`${s}\``;
    assert.equal(formatAllowedProjects([]), "none (deny-all)");
    assert.equal(formatAllowedProjects(undefined), "none (deny-all)");
    assert.equal(formatAllowedProjects(["*"]), "*");
    assert.equal(formatAllowedProjects(["a", "b"]), "a, b");

    const md = formatMeshPeersMarkdown(
      [
        {
          node_id: "n1",
          node_urn: "urn:kervan:node:1",
          alias: "laptop",
          trust_tier: "worker",
          endpoints: ["192.168.1.2:7100"],
          allowed_projects: [],
        },
      ],
      code,
    );
    assert.match(md, /none \(deny-all\)/);
    assert.doesNotMatch(md, /\*Projects\*: \*/);
  });

  test("scan markdown renders beacon rejections alongside empty scan (#914)", () => {
    const code = (s: string) => `\`${s}\``;
    const res = {
      discovered: [],
      rejections: [
        {
          alias: "stale-box",
          fingerprint: "abcdef123456",
          reason: "skew" as const,
          detail: "beacon clock skew 340s",
          count: 3,
          last_seen_at: 1000,
        },
      ],
    };
    const md = formatMeshScanMarkdown(
      normalizeMeshDiscovered(res),
      code,
      normalizeMeshRejections(res),
    );
    assert.match(md, /Rejected Discovery Beacons/);
    assert.match(md, /stale-box/);
    assert.match(md, /skew x3/);
    assert.match(md, /340s/);
  });
});
