import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  BasePermissionManager,
  LATE_REPLY_GRACE_MS,
  parsePermissionReply,
  formatPermissionRequest,
} from "./permissionBridge.js";
import { markdownFormatter } from "./formatters/markdown.js";

describe("Gateway PermissionBridge", () => {
  it("parsePermissionReply normalizes keywords correctly", () => {
    assert.equal(parsePermissionReply("yes"), "allow");
    assert.equal(parsePermissionReply("Y"), "allow");
    assert.equal(parsePermissionReply("allow"), "allow");
    assert.equal(parsePermissionReply("always"), "allow_always");
    assert.equal(parsePermissionReply("a"), "allow_always");
    assert.equal(parsePermissionReply("no"), "deny");
    assert.equal(parsePermissionReply("N"), "deny");
    assert.equal(parsePermissionReply("deny"), "deny");
    assert.equal(parsePermissionReply("something else"), null);
    assert.equal(parsePermissionReply(""), null);
  });

  it("formatPermissionRequest formats readable prompt with targetPath", () => {
    const text = formatPermissionRequest(
      "bash",
      "rm -rf /tmp/test",
      120,
      "/etc/hosts",
      markdownFormatter,
    );
    assert.match(text, /Permission Request/);
    assert.match(text, /Tool:/);
    assert.match(text, /bash/);
    assert.match(text, /\/etc\/hosts/);
    assert.match(text, /120s/);
  });

  it("handles standard allow / deny lifecycle with RPC target", async () => {
    const calls: Array<{ method: string; params: any }> = [];
    const target = {
      async request(method: string, params?: unknown) {
        calls.push({ method, params });
        return { delivered: true };
      },
    };

    const pm = new BasePermissionManager<string>();
    pm.registerPending(
      "chat-123",
      { tool_use_id: "tu-1", tool_name: "bash" },
      () => {},
      10,
    );

    assert.equal(pm.getPending("chat-123")?.tool_use_id, "tu-1");

    const res = await pm.handleResponse("chat-123", "yes", target);
    assert.deepEqual(res, { decision: "allow", delivered: true });
    assert.equal(pm.getPending("chat-123"), null);
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, "permissionResponse");
    assert.equal(calls[0].params.decision, "allow");

    // Late reply immediately after resolution triggers grace period
    const lateRes = await pm.handleResponse("chat-123", "yes", target);
    assert.equal(lateRes, "late");
    pm.cleanup();
  });

  it("supersedes previous request when new one arrives", () => {
    const events: string[] = [];
    const pm = new BasePermissionManager<string>();
    pm.registerPending(
      "chat-1",
      { tool_use_id: "tu-old", tool_name: "bash" },
      (_k, id, reason) => events.push(`${id}:${reason}`),
      10,
    );

    pm.registerPending(
      "chat-1",
      { tool_use_id: "tu-new", tool_name: "git" },
      (_k, id, reason) => events.push(`${id}:${reason}`),
      10,
    );

    assert.deepEqual(events, ["tu-old:superseded"]);
    assert.equal(pm.getPending("chat-1")?.tool_use_id, "tu-new");
    pm.cleanup();
  });

  it("a failing RPC target logs through the component logger, redacted", async () => {
    const lines: string[] = [];
    const originalError = console.error;
    console.error = (line?: unknown) => {
      lines.push(String(line));
    };
    try {
      const target = {
        async request() {
          throw new Error(
            "daemon unreachable token=123456789:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
          );
        },
      };
      const pm = new BasePermissionManager<string>();
      pm.registerPending(
        "chat-x",
        { tool_use_id: "tu-9", tool_name: "bash" },
        () => {},
        10,
      );
      const res = await pm.resolvePending("chat-x", "deny", target);
      assert.deepEqual(res, { decision: "deny", delivered: false });
    } finally {
      console.error = originalError;
    }
    const joined = lines.join("\n");
    assert.match(joined, /failed to deliver permissionResponse/);
    // Gateway diagnostics can carry token-shaped error text; the component
    // logger must scrub it instead of emitting it raw to stderr.
    assert.doesNotMatch(
      joined,
      /123456789:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA/,
    );
    assert.match(joined, /REDACTED/);
  });

  it("prunes stale lastResolved entries on resolve and register", async () => {
    const originalNow = Date.now;
    let now = 1_000_000;
    Date.now = () => now;
    try {
      const target = {
        async request() {
          return { delivered: true };
        },
      };
      const pm = new BasePermissionManager<string>();
      const lastResolved = (
        pm as unknown as { lastResolved: Map<string, number> }
      ).lastResolved;

      pm.registerPending(
        "chat-old",
        { tool_use_id: "tu-old", tool_name: "bash" },
        () => {},
        10,
      );
      await pm.resolvePending("chat-old", "allow", target);
      assert.deepEqual([...lastResolved.keys()], ["chat-old"]);

      // Past the late-reply grace window, registering chat-new prunes
      // chat-old instead of retaining it indefinitely.
      now += LATE_REPLY_GRACE_MS + 1;
      pm.registerPending(
        "chat-new",
        { tool_use_id: "tu-new", tool_name: "bash" },
        () => {},
        10,
      );
      assert.equal(lastResolved.has("chat-old"), false);

      await pm.resolvePending("chat-new", "allow", target);
      assert.deepEqual([...lastResolved.keys()], ["chat-new"]);
      pm.cleanup();
    } finally {
      Date.now = originalNow;
    }
  });
});
