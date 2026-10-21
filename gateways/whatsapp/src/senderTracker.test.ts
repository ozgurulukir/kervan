import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { SenderTracker } from "./senderTracker.js";
import type { PermissionRequest } from "./senderTracker.js";

describe("SenderTracker", () => {
  it("registers new senders with default initial state", () => {
    const tracker = new SenderTracker();
    const phone = "15550000001";
    const jid = "15550000001@s.whatsapp.net";

    assert.equal(tracker.hasSender(phone), false);
    tracker.registerSender(phone, jid, false);

    assert.equal(tracker.hasSender(phone), true);
    assert.equal(tracker.getJid(phone), jid);

    const state = tracker.getState(phone);
    assert.deepEqual(state, {
      jid,
      isGroup: false,
      responseAccumulator: "",
      pendingPermission: null,
      messageCount: 1,
    });
  });

  it("updates existing sender while preserving accumulator, pending permission, and incrementing message count", () => {
    const tracker = new SenderTracker();
    const phone = "15550000001";
    const initialJid = "15550000001@s.whatsapp.net";
    const groupJid = "123456789@g.us";

    tracker.registerSender(phone, initialJid, false);
    tracker.accumulate(phone, "Hello world");

    const req: PermissionRequest = {
      tool_use_id: "tu_123",
      tool_name: "bash",
      description: "run command",
      expiresAt: Date.now() + 60000,
    };
    tracker.setPendingPermission(phone, req);

    // Re-register sender with updated JID and group status
    tracker.registerSender(phone, groupJid, true);

    const state = tracker.getState(phone);
    assert.equal(state?.jid, groupJid);
    assert.equal(state?.isGroup, true);
    assert.equal(state?.responseAccumulator, "Hello world");
    assert.deepEqual(state?.pendingPermission, req);
    assert.equal(state?.messageCount, 2);
  });

  it("returns null/undefined/false for non-existent senders", () => {
    const tracker = new SenderTracker();
    const phone = "15550000002";

    assert.equal(tracker.hasSender(phone), false);
    assert.equal(tracker.getJid(phone), null);
    assert.equal(tracker.getState(phone), undefined);
    assert.equal(tracker.getAccumulated(phone), "");
    assert.equal(tracker.getPendingPermission(phone), null);
  });

  it("accumulates and clears response text", () => {
    const tracker = new SenderTracker();
    const phone = "15550000001";

    // Unregistered phone accumulate call is ignored
    tracker.accumulate("99999999999", "ignored");
    assert.equal(tracker.getAccumulated("99999999999"), "");

    tracker.registerSender(phone, "15550000001@s.whatsapp.net", false);

    tracker.accumulate(phone, "Chunk 1; ");
    tracker.accumulate(phone, "Chunk 2.");
    assert.equal(tracker.getAccumulated(phone), "Chunk 1; Chunk 2.");

    tracker.clearAccumulator(phone);
    assert.equal(tracker.getAccumulated(phone), "");
    assert.equal(tracker.hasSender(phone), true);

    // Unregistered clear call doesn't throw or affect anything
    tracker.clearAccumulator("99999999999");
  });

  it("sets, gets, replaces, and clears pending permission requests", () => {
    const tracker = new SenderTracker();
    const phone = "15550000001";

    const req1: PermissionRequest = {
      tool_use_id: "tu_1",
      tool_name: "bash",
      description: "ls",
      expiresAt: 1000,
    };
    const req2: PermissionRequest = {
      tool_use_id: "tu_2",
      tool_name: "edit",
      description: "file write",
      expiresAt: 2000,
    };

    // Unregistered phone set call is ignored
    tracker.setPendingPermission("99999999999", req1);
    assert.equal(tracker.getPendingPermission("99999999999"), null);

    tracker.registerSender(phone, "15550000001@s.whatsapp.net", false);

    tracker.setPendingPermission(phone, req1);
    assert.deepEqual(tracker.getPendingPermission(phone), req1);

    // Replaces previous request
    tracker.setPendingPermission(phone, req2);
    assert.deepEqual(tracker.getPendingPermission(phone), req2);

    tracker.clearPendingPermission(phone);
    assert.equal(tracker.getPendingPermission(phone), null);
    assert.equal(tracker.hasSender(phone), true);

    // Unregistered clear call is ignored
    tracker.clearPendingPermission("99999999999");
  });

  it("calculates active sender count and retrieves all senders", () => {
    const tracker = new SenderTracker();
    const p1 = "15550000001";
    const p2 = "15550000002";
    const p3 = "15550000003";

    assert.equal(tracker.getActiveSenderCount(), 0);
    assert.deepEqual(tracker.getAllSenders(), []);

    tracker.registerSender(p1, "p1@s.whatsapp.net", false);
    tracker.registerSender(p2, "p2@s.whatsapp.net", false);
    tracker.registerSender(p3, "p3@s.whatsapp.net", false);

    assert.deepEqual(tracker.getAllSenders(), [p1, p2, p3]);
    assert.equal(tracker.getActiveSenderCount(), 0);

    // p1 active via accumulator
    tracker.accumulate(p1, "response");
    assert.equal(tracker.getActiveSenderCount(), 1);

    // p2 active via pending permission
    tracker.setPendingPermission(p2, {
      tool_use_id: "tu_1",
      tool_name: "bash",
      description: "cmd",
      expiresAt: 100,
    });
    assert.equal(tracker.getActiveSenderCount(), 2);

    // p1 clear accumulator -> active count drops to 1 (only p2 active)
    tracker.clearAccumulator(p1);
    assert.equal(tracker.getActiveSenderCount(), 1);

    // p2 clear permission -> active count drops to 0
    tracker.clearPendingPermission(p2);
    assert.equal(tracker.getActiveSenderCount(), 0);
  });
});
