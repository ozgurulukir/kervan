import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  findDiscoveredPeer,
  formatMeshPeersMarkdown,
  formatMeshPendingMarkdown,
  formatMeshScanMarkdown,
  normalizeMeshDiscovered,
  normalizeMeshPeers,
  normalizeMeshPending,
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
});
