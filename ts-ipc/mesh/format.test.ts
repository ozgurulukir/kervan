import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  findDiscoveredPeer,
  formatAllowedProjects,
  formatMeshPeersMarkdown,
  formatMeshPendingMarkdown,
  formatMeshScanMarkdown,
  formatMeshStatusMarkdown,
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

  test("display formatters strip bidi/format controls from peer alias and detail (#1011)", () => {
    const code = (s: string) => `\`${s}\``;
    const evil = "bad\u202e\u200bnode";
    const peersMd = formatMeshPeersMarkdown(
      [
        {
          node_id: "n1",
          node_urn: "urn:kervan:node:1",
          alias: evil,
          trust_tier: "worker",
          endpoints: ["127.0.0.1:7100"],
        },
      ],
      code,
    );
    assert.match(peersMd, /badnode/);
    assert.doesNotMatch(peersMd, /\u202e|\u200b/);

    const scanMd = formatMeshScanMarkdown(
      [
        {
          alias: evil,
          node_id: "n2",
          node_urn: "urn:kervan:node:2",
          endpoints: ["10.0.0.2:7100"],
        },
      ],
      code,
      [
        {
          alias: evil,
          fingerprint: "abcdef123456",
          reason: "signature" as const,
          detail: "bad\u061cdetail",
          count: 1,
          last_seen_at: 1000,
        },
      ],
    );
    assert.doesNotMatch(scanMd, /\u202e|\u200b|\u061c/);
    assert.match(scanMd, /baddetail/);

    const statusMd = formatMeshStatusMarkdown(
      {
        enabled: true,
        node_id: "n0",
        node_urn: "urn:kervan:node:0",
        alias: evil,
        bind_addr: "0.0.0.0",
        listen_port: 7100,
        active_peer_count: 0,
        pending_consent_count: 0,
        pinned_peer_count: 0,
        beacon_rejections: [
          {
            alias: evil,
            fingerprint: "abcdef123456",
            reason: "format" as const,
            detail: "bad\u200bdetail",
            count: 2,
            last_seen_at: 1000,
          },
        ],
      },
      { bold: (t: string) => t, code },
    );
    assert.doesNotMatch(statusMd, /\u202e|\u200b/);
    assert.match(statusMd, /baddetail/);

    const pendingMd = formatMeshPendingMarkdown([
      {
        candidate_peer: {
          alias: evil,
          node_urn: "urn:kervan:node:3",
          node_id: "n3",
        },
        sas_code: "123456",
        remote_addr: "10.0.0.3:7100",
      },
    ]);
    assert.match(pendingMd, /badnode/);
    assert.doesNotMatch(pendingMd, /\u202e|\u200b/);
  });

  test("display formatters strip controls from endpoints and projects (#1034)", () => {
    const code = (s: string) => `\`${s}\``;
    const evilEp = "\u001b[2J\u202e10.0.0.2:7100";
    const scanMd = formatMeshScanMarkdown(
      [
        {
          alias: "beta",
          node_id: "n2",
          node_urn: "urn:kervan:node:2",
          endpoints: [evilEp],
        },
      ],
      code,
    );
    assert.doesNotMatch(scanMd, /\u001b|\u202e/);
    assert.match(scanMd, /10\.0\.0\.2:7100/);

    const peersMd = formatMeshPeersMarkdown(
      [
        {
          node_id: "n1",
          node_urn: "urn:kervan:node:1",
          alias: "alpha",
          trust_tier: "worker",
          endpoints: [evilEp],
          allowed_projects: ["good\u200bproj"],
        },
      ],
      code,
    );
    assert.doesNotMatch(peersMd, /\u001b|\u202e|\u200b/);
    assert.match(peersMd, /goodproj/);
    // Routing/matching stays raw: the sanitized form is display-only.
    assert.equal(
      resolveDiscoveredEndpoint({
        alias: "beta",
        node_id: "n2",
        node_urn: "urn:kervan:node:2",
        endpoints: [evilEp],
      }),
      evilEp,
    );
  });

  test("#1299: disabled scan/status render explicit disabled state, never an empty scan", () => {
    const code = (s: string) => `\`${s}\``;
    const scanMd = formatMeshScanMarkdown([], code, [], "disabled", false);
    assert.match(scanMd, /Mesh is disabled/);
    assert.match(scanMd, /mesh\.enabled=false/);
    assert.doesNotMatch(scanMd, /No active peers discovered/);

    const discOffMd = formatMeshScanMarkdown([], code, [], "disabled", true);
    assert.match(discOffMd, /Mesh discovery is disabled/);
    assert.match(discOffMd, /discovery_enabled=false/);
    assert.doesNotMatch(discOffMd, /mesh\.enabled=false/);
    assert.doesNotMatch(discOffMd, /No active peers discovered/);

    const unavailMd = formatMeshScanMarkdown([], code, [], "unavailable");
    assert.match(unavailMd, /discovery is unavailable/);
    assert.doesNotMatch(unavailMd, /No active peers discovered/);

    assert.match(formatMeshScanMarkdown([], code), /No active peers/);

    const statusMd = formatMeshStatusMarkdown(
      {
        enabled: false,
        node_id: "n0",
        node_urn: "urn:kervan:node:0",
        alias: "off-node",
        active_peer_count: 0,
        pending_consent_count: 0,
        pinned_peer_count: 0,
        server_running: false,
        discovery_running: false,
        discovery_enabled: false,
      },
      { bold: (t: string) => t, code },
    );
    assert.match(statusMd, /Mesh\*\*: disabled/);
    assert.doesNotMatch(statusMd, /Listen Socket.*:\d+/);
    assert.match(statusMd, /unbound/);
  });

  test("status markdown sanitizes pending tool-consent fields (#1520)", () => {
    const code = (s: string) => `\`${s}\``;
    const statusMd = formatMeshStatusMarkdown(
      {
        enabled: true,
        node_id: "n0",
        node_urn: "urn:kervan:node:0",
        alias: "me",
        bind_addr: "127.0.0.1",
        listen_port: 7100,
        active_peer_count: 0,
        pending_consent_count: 1,
        pinned_peer_count: 0,
        pending_tool_consents: [
          {
            tool_name: "Bash\u001b]52;c;AAAA\u0007\u001b[2J\u202e",
            originating_node_id: "node-1\u001b[31m\u200b",
            risk_tier: "high",
            command_summary: "\u001b[2J\u202e forged prompt",
            request_id: "req-1",
          },
        ],
      },
      { bold: (t: string) => t, code },
    );
    assert.doesNotMatch(statusMd, /\u001b|\u202e|\u200b/);
    assert.match(statusMd, /Bash/);
    assert.match(statusMd, /node-1/);
    assert.match(statusMd, /forged prompt/);
  });

  test("matching stays raw: findDiscoveredPeer matches the unstripped alias (#1011)", () => {
    const evil = "bad\u202enode";
    const disc = {
      alias: evil,
      node_id: "n2",
      node_urn: "urn:kervan:node:2",
      endpoints: ["10.0.0.2:7100"],
    };
    assert.equal(findDiscoveredPeer([disc], evil)?.node_id, "n2");
    assert.equal(findDiscoveredPeer([disc], "badnode"), undefined);
  });
});
