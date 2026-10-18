import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  isMailboxMethod,
  sanitizeMailboxParams,
  normalizeMailboxMessage,
  normalizeMailboxList,
  normalizeMailboxDetail,
  normalizeMailboxThread,
  normalizeMailboxHealth,
  normalizeMailboxResult,
} from "./mailboxApi.js";

const fullMessage = {
  message_id: "m-1",
  from: "urn:node:alpha",
  to: "urn:node:beta",
  type: "data",
  payload: { body: "hello" },
  correlation_id: "c-1",
  reply_to: null,
  created_at: 1700000000,
  expires_at: 1700003600,
  ref_artifact_urn: "urn:baoclaw:artifact:proj:x",
  ref_artifact_hash: "hash-v1",
  sender_tier: "peer",
  provenance: {
    peer: "urn:node:alpha",
    alias: "alpha",
    tier: "governor",
    attestation: "verified",
  },
};

describe("isMailboxMethod", () => {
  test("accepts exactly the four read-only methods", () => {
    assert.equal(isMailboxMethod("mailbox.list"), true);
    assert.equal(isMailboxMethod("mailbox.detail"), true);
    assert.equal(isMailboxMethod("mailbox.thread"), true);
    assert.equal(isMailboxMethod("mailbox.health"), true);
  });

  test("rejects non-whitelisted and non-string methods", () => {
    assert.equal(isMailboxMethod("mailbox.send"), false);
    assert.equal(isMailboxMethod("mailboxList"), false);
    assert.equal(isMailboxMethod("fs.write"), false);
    assert.equal(isMailboxMethod(42), false);
    assert.equal(isMailboxMethod(undefined), false);
  });
});

describe("sanitizeMailboxParams", () => {
  test("param-less methods pass with no params", () => {
    assert.deepEqual(sanitizeMailboxParams("mailbox.list"), { ok: true });
    assert.deepEqual(sanitizeMailboxParams("mailbox.health", { junk: 1 }), {
      ok: true,
    });
  });

  test("detail requires a non-empty string message_id", () => {
    assert.deepEqual(
      sanitizeMailboxParams("mailbox.detail", { message_id: "m-1" }),
      {
        ok: true,
        params: { message_id: "m-1" },
      },
    );
    assert.equal(sanitizeMailboxParams("mailbox.detail", {}).ok, false);
    assert.equal(
      sanitizeMailboxParams("mailbox.detail", { message_id: "  " }).ok,
      false,
    );
    assert.equal(
      sanitizeMailboxParams("mailbox.detail", { message_id: 7 }).ok,
      false,
    );
    assert.equal(sanitizeMailboxParams("mailbox.detail", undefined).ok, false);
  });

  test("thread requires correlation_id and drops unknown keys", () => {
    assert.deepEqual(
      sanitizeMailboxParams("mailbox.thread", {
        correlation_id: "c-1",
        evil: "x",
      }),
      { ok: true, params: { correlation_id: "c-1" } },
    );
    assert.equal(
      sanitizeMailboxParams("mailbox.thread", { message_id: "m-1" }).ok,
      false,
    );
  });
});

describe("normalizeMailboxMessage", () => {
  test("maps the full daemon envelope", () => {
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(fullMessage, warnings);
    assert.ok(m);
    assert.deepEqual(warnings, []);
    assert.equal(m.messageId, "m-1");
    assert.equal(m.from, "urn:node:alpha");
    assert.equal(m.to, "urn:node:beta");
    assert.equal(m.type, "data");
    assert.equal(m.correlationId, "c-1");
    assert.equal(m.createdAt, 1700000000);
    assert.equal(m.expiresAt, 1700003600);
    assert.equal(m.refArtifactUrn, "urn:baoclaw:artifact:proj:x");
    assert.equal(m.refArtifactHash, "hash-v1");
    assert.equal(m.senderTier, "peer");
    assert.deepEqual(m.provenance, {
      peer: "urn:node:alpha",
      alias: "alpha",
      tier: "governor",
      attestation: "verified",
    });
    assert.equal(m.queuedPeer, null);
    assert.deepEqual(m.raw, fullMessage);
  });

  test("handles null alias/tier and queued_peer without warnings", () => {
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(
      {
        message_id: "m-2",
        from: "urn:node:ghost",
        provenance: {
          peer: "urn:node:ghost",
          alias: null,
          tier: null,
          attestation: "missing",
        },
        queued_peer: "urn:node:beta",
      },
      warnings,
    );
    assert.ok(m);
    assert.deepEqual(warnings, []);
    assert.equal(m.provenance.alias, null);
    assert.equal(m.provenance.tier, null);
    assert.equal(m.provenance.attestation, "missing");
    assert.equal(m.queuedPeer, "urn:node:beta");
  });

  test("unmatched peer degrades to unknown_peer provenance", () => {
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(
      {
        message_id: "m-3",
        from: "x",
        provenance: { peer: "", attestation: "verified" },
      },
      warnings,
    );
    assert.ok(m);
    assert.equal(m.provenance.peer, "unknown_peer");
    assert.equal(m.provenance.alias, null);
  });

  test("unknown attestation value coerces to invalid with a warning", () => {
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(
      { message_id: "m-4", provenance: { peer: "p", attestation: "magic" } },
      warnings,
    );
    assert.ok(m);
    assert.equal(m.provenance.attestation, "invalid");
    assert.equal(warnings.length, 1);
  });

  test("self attestation passes through uncoerced, without warnings", () => {
    // The Rust daemon (shared_client/mesh.rs) emits attestation:"self" for
    // self-addressed loopback mail whose signature verifies against the
    // node's own key. It must not be coerced to "invalid" (which is what the
    // mailbox panel showed before "self" joined the whitelist).
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(
      {
        message_id: "m-self",
        from: "self",
        to: "self",
        type: "status_ping",
        payload: { body: "loopback" },
        provenance: {
          peer: "self",
          alias: "self",
          tier: "worker",
          attestation: "self",
        },
      },
      warnings,
    );
    assert.ok(m);
    assert.deepEqual(warnings, []);
    assert.deepEqual(m.provenance, {
      peer: "self",
      alias: "self",
      tier: "worker",
      attestation: "self",
    });
    assert.notEqual(m.provenance.attestation, "invalid");
  });

  test("malformed entries are skipped with a warning, never throw", () => {
    for (const garbage of [null, undefined, 42, "nope", [], true]) {
      const warnings: string[] = [];
      assert.equal(normalizeMailboxMessage(garbage, warnings), null);
      assert.equal(warnings.length, 1);
    }
  });

  test("partial entries keep null fields and warn on missing id", () => {
    const warnings: string[] = [];
    const m = normalizeMailboxMessage(
      { from: "x", created_at: "soon" },
      warnings,
    );
    assert.ok(m);
    assert.equal(m.messageId, null);
    assert.equal(m.createdAt, null);
    assert.ok(warnings.some((w) => w.includes("message_id")));
    assert.ok(warnings.some((w) => w.includes("created_at")));
  });
});

describe("normalizeMailboxList", () => {
  test("maps folders and generated_at", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList(
      {
        folders: {
          inbox: [fullMessage],
          outbox: [],
          queued: [fullMessage],
          expired: [],
        },
        generated_at: 1700000100,
      },
      warnings,
    );
    assert.deepEqual(warnings, []);
    assert.equal(list.folders.inbox.length, 1);
    assert.equal(list.folders.queued.length, 1);
    assert.equal(list.folders.outbox.length, 0);
    assert.equal(list.generatedAt, 1700000100);
  });

  test("malformed folder entries are skipped with warnings", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList(
      {
        folders: {
          inbox: [fullMessage, null, "junk"],
          outbox: [],
          queued: [],
          expired: [],
        },
      },
      warnings,
    );
    assert.equal(list.folders.inbox.length, 1);
    assert.equal(warnings.length, 2);
  });

  test("missing folders object degrades to empty folders", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList({}, warnings);
    assert.deepEqual(list.folders.inbox, []);
    assert.equal(list.generatedAt, null);
    assert.ok(warnings.some((w) => w.includes("folders")));
  });

  test("non-object response never throws", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList("nope", warnings);
    assert.equal(list.generatedAt, null);
    assert.equal(warnings.length, 1);
  });
});

describe("attestation self through the list entry point", () => {
  const selfEnvelope = {
    message_id: "m-self",
    from: "self",
    to: "self",
    type: "status_ping",
    payload: { body: "loopback" },
    correlation_id: "c-self",
    provenance: {
      peer: "self",
      alias: "self",
      tier: "worker",
      attestation: "self",
    },
  };

  test("normalizeMailboxList yields attestation 'self', no warnings, no coercion", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList(
      {
        folders: { inbox: [selfEnvelope], outbox: [], queued: [], expired: [] },
        generated_at: 1700000000,
      },
      warnings,
    );
    assert.deepEqual(warnings, []);
    assert.equal(list.folders.inbox.length, 1);
    assert.deepEqual(list.folders.inbox[0].provenance, {
      peer: "self",
      alias: "self",
      tier: "worker",
      attestation: "self",
    });
    assert.notEqual(list.folders.inbox[0].provenance.attestation, "invalid");
  });

  test("unknown garbage attestation still coerces to invalid (guard)", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxList(
      {
        folders: {
          inbox: [
            {
              message_id: "m-garbage",
              provenance: { peer: "p", attestation: "bogus_status" },
            },
          ],
          outbox: [],
          queued: [],
          expired: [],
        },
      },
      warnings,
    );
    assert.equal(list.folders.inbox[0].provenance.attestation, "invalid");
    assert.ok(warnings.some((w) => w.includes("unknown attestation status")));
  });
});

describe("normalizeMailboxDetail", () => {
  test("returns null message for a miss", () => {
    const warnings: string[] = [];
    assert.deepEqual(normalizeMailboxDetail({ message: null }, warnings), {
      message: null,
    });
    assert.deepEqual(warnings, []);
  });

  test("returns the normalized message", () => {
    const warnings: string[] = [];
    const detail = normalizeMailboxDetail({ message: fullMessage }, warnings);
    assert.ok(detail.message);
    assert.equal(detail.message.messageId, "m-1");
  });
});

describe("normalizeMailboxThread", () => {
  test("maps correlation_id and messages", () => {
    const warnings: string[] = [];
    const thread = normalizeMailboxThread(
      { correlation_id: "c-1", messages: [fullMessage] },
      warnings,
    );
    assert.deepEqual(warnings, []);
    assert.equal(thread.correlationId, "c-1");
    assert.equal(thread.messages.length, 1);
  });

  test("non-object response degrades safely", () => {
    const warnings: string[] = [];
    const thread = normalizeMailboxThread(7, warnings);
    assert.equal(thread.correlationId, null);
    assert.deepEqual(thread.messages, []);
  });
});

describe("normalizeMailboxHealth", () => {
  test("maps peers and journal stats", () => {
    const warnings: string[] = [];
    const health = normalizeMailboxHealth(
      {
        peers: [
          {
            peer: "urn:node:alpha",
            alias: "alpha",
            tier: "governor",
            inbox_depth: 3,
            inbox_capacity: 64,
            outbound_depth: 1,
            drops: 0,
          },
        ],
        journal_stats: {
          outbound_dropped: 0,
          inbox_dropped: 0,
          delivered_total: 12,
          duplicates_suppressed: 1,
          expired_dropped: 2,
          stale_dropped: 0,
          rejected_total: 0,
          acked_total: 10,
          wakes_fired: 5,
          outbound_pending: 1,
          peers_with_pending: 1,
          inbox_depth: 3,
        },
      },
      warnings,
    );
    assert.deepEqual(warnings, []);
    assert.equal(health.peers.length, 1);
    assert.equal(health.peers[0].inboxCapacity, 64);
    assert.equal(health.journalStats.deliveredTotal, 12);
    assert.equal(health.journalStats.wakesFired, 5);
  });

  test("missing numeric fields default to 0 with warnings for the block", () => {
    const warnings: string[] = [];
    const health = normalizeMailboxHealth({ peers: [{ peer: "p" }] }, warnings);
    assert.equal(health.peers[0].inboxDepth, 0);
    assert.equal(health.peers[0].inboxCapacity, 0);
    assert.equal(health.journalStats.ackedTotal, 0);
    assert.ok(warnings.some((w) => w.includes("journal_stats")));
  });

  test("malformed peer entries are skipped, never throw", () => {
    const warnings: string[] = [];
    const health = normalizeMailboxHealth(
      { peers: [null, { peer: "p" }], journal_stats: {} },
      warnings,
    );
    assert.equal(health.peers.length, 1);
    assert.ok(warnings.some((w) => w.includes("peer")));
  });
});

describe("normalizeMailboxResult", () => {
  test("dispatches to the per-method normalizer", () => {
    const warnings: string[] = [];
    const list = normalizeMailboxResult(
      "mailbox.list",
      {
        folders: { inbox: [fullMessage], outbox: [], queued: [], expired: [] },
        generated_at: 1700000000,
      },
      warnings,
    );
    assert.ok(list && "folders" in list);
    assert.equal(("folders" in list ? list.folders.inbox : []).length, 1);

    const detail = normalizeMailboxResult(
      "mailbox.detail",
      { message: fullMessage },
      warnings,
    );
    assert.ok(detail && "message" in detail);

    const thread = normalizeMailboxResult(
      "mailbox.thread",
      { correlation_id: "c-1", messages: [] },
      warnings,
    );
    assert.ok(thread && "messages" in thread);

    const health = normalizeMailboxResult(
      "mailbox.health",
      { peers: [], journal_stats: {} },
      warnings,
    );
    assert.ok(health && "journalStats" in health);
    assert.deepEqual(warnings, []);
  });

  test("malformed responses degrade to empty shapes, never throw", () => {
    for (const garbage of [null, undefined, 42, "nope", []]) {
      const warnings: string[] = [];
      const list = normalizeMailboxResult("mailbox.list", garbage, warnings);
      assert.ok(list && "folders" in list);
      assert.equal(("folders" in list ? list.folders.inbox : []).length, 0);
      assert.ok(warnings.length > 0);
    }
  });
});
