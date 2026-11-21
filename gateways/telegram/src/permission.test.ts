/**
 * Unit tests for the Telegram permission prompt state machine:
 * keyword parsing, supersede/expiry semantics, and cleanup.
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import {
  TelegramPermissionManager,
  buildPermissionKeyboard,
  formatPermissionRequest,
  parsePermissionReply,
} from "./permission.js";
import { isPromptBoundReply } from "./authorization.js";

/** Recording fake for the control-channel RPC target. */
function makeFakeTarget(delivered = true) {
  const calls: Array<{ method: string; params: any }> = [];
  return {
    calls,
    async request(method: string, params?: unknown) {
      calls.push({ method, params });
      return { delivered };
    },
  };
}

test("parsePermissionReply keyword matrix", () => {
  const table: Array<[string, string | null]> = [
    ["y", "allow"],
    ["Yes", "allow"],
    ["  allow  ", "allow"],
    ["a", "allow_always"],
    ["ALWAYS", "allow_always"],
    ["n", "deny"],
    ["No", "deny"],
    ["deny", "deny"],
    ["maybe", null],
    ["", null],
    ["please allow", null],
  ];
  for (const [input, expected] of table) {
    assert.equal(parsePermissionReply(input), expected, `input: ${input}`);
  }
});

test("formatPermissionRequest includes tool name and escaped preview", () => {
  const text = formatPermissionRequest("Bash", '{"command":"echo <hi>"}', 300);
  assert.match(text, /Bash/);
  assert.match(text, /&lt;hi&gt;/);
  assert.match(text, /auto-denied after 300s/);
});

test("buildPermissionKeyboard carries decision-only callback_data", () => {
  const kb = buildPermissionKeyboard() as {
    inline_keyboard: Array<Array<{ callback_data: string }>>;
  };
  const flat = kb.inline_keyboard.flat();
  assert.equal(flat.length, 3);
  for (const button of flat) {
    assert.ok(button.callback_data.length <= 64, "callback_data byte cap");
    assert.match(button.callback_data, /^perm:(allow|always|deny)$/);
  }
});

test("registerPending stores pending; resolvePending forwards and clears it", async () => {
  const mgr = new TelegramPermissionManager();
  const target = makeFakeTarget();
  mgr.registerPending(1, { tool_use_id: "tu_1", tool_name: "Bash" }, () => {});
  assert.equal(mgr.getPending(1)?.tool_use_id, "tu_1");
  const resolved = await mgr.resolvePending(1, "allow", target);
  assert.deepEqual(resolved, { decision: "allow", delivered: true });
  assert.equal(mgr.getPending(1), null);
  assert.equal(await mgr.resolvePending(1, "deny", target), null);
  assert.deepEqual(target.calls, [
    {
      method: "permissionResponse",
      params: { tool_use_id: "tu_1", decision: "allow" },
    },
  ]);
});

test("resolvePending derives the allow_always rule from the tool name", async () => {
  const mgr = new TelegramPermissionManager();
  const target = makeFakeTarget();
  mgr.registerPending(
    7,
    { tool_use_id: "tu_2", tool_name: "FileWrite" },
    () => {},
  );
  await mgr.resolvePending(7, "allow_always", target);
  assert.equal(target.calls[0].params.rule, "FileWrite");
  mgr.cleanup();
});

test("supersede invokes onExpire with the OLD id and reason 'superseded'", () => {
  const mgr = new TelegramPermissionManager();
  const fired: Array<{ id: string; reason: string }> = [];
  // The gateway passes the same closure to every registration; the manager
  // invokes the NEW call's callback with the OLD request's id.
  const onExpire = (
    _chatId: number,
    toolUseId: string,
    reason: "timeout" | "superseded",
  ) => {
    fired.push({ id: toolUseId, reason });
  };

  mgr.registerPending(
    1,
    { tool_use_id: "tu_old", tool_name: "Bash" },
    onExpire,
    50,
  );
  mgr.registerPending(
    1,
    { tool_use_id: "tu_new", tool_name: "Bash" },
    onExpire,
    50,
  );

  assert.deepEqual(fired, [{ id: "tu_old", reason: "superseded" }]);
  assert.equal(mgr.getPending(1)?.tool_use_id, "tu_new");
  // Supersede also marks the chat as recently resolved, so a late keyword
  // meant for the OLD prompt is acked instead of reaching the new state.
  assert.equal(mgr.isRecentlyResolved(1), true);
  mgr.cleanup();
});

test("expiry invokes onExpire with reason 'timeout' and clears pending", async () => {
  const mgr = new TelegramPermissionManager();
  const fired: Array<{ id: string; reason: string }> = [];
  mgr.registerPending(
    1,
    { tool_use_id: "tu_x", tool_name: "Bash" },
    (_c, toolUseId, reason) => {
      fired.push({ id: toolUseId, reason });
    },
    20,
  );
  await new Promise((r) => setTimeout(r, 60));
  assert.deepEqual(fired, [{ id: "tu_x", reason: "timeout" }]);
  assert.equal(mgr.getPending(1), null);
});

test("cleanup cancels pending timers so no expiry fires", async () => {
  const mgr = new TelegramPermissionManager();
  const fired: unknown[] = [];
  mgr.registerPending(
    1,
    { tool_use_id: "tu_1", tool_name: "Bash" },
    (...args) => {
      fired.push(args);
    },
    20,
  );
  mgr.cleanup();
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(fired.length, 0);
  assert.equal(mgr.getPending(1), null);
});

test("isRecentlyResolved tracks resolution from expiry and explicit resolve", async () => {
  const mgr = new TelegramPermissionManager();
  assert.equal(mgr.isRecentlyResolved(1), false); // nothing ever resolved

  mgr.registerPending(
    1,
    { tool_use_id: "tu_1", tool_name: "Bash" },
    () => {},
    20,
  );
  await new Promise((r) => setTimeout(r, 60)); // expiry fires
  assert.equal(mgr.getPending(1), null);
  assert.equal(mgr.isRecentlyResolved(1, 60_000), true);
  assert.equal(mgr.isRecentlyResolved(1, 20), false); // grace elapsed

  mgr.registerPending(1, { tool_use_id: "tu_2", tool_name: "Bash" }, () => {});
  await mgr.resolvePending(1, "allow", makeFakeTarget());
  assert.equal(mgr.isRecentlyResolved(1), true);
  mgr.cleanup();
  assert.equal(mgr.isRecentlyResolved(1), false); // shutdown wipes history
});

test("formatPermissionRequest highlights the out-of-boundary target", () => {
  const text = formatPermissionRequest(
    "FileWrite",
    '{"file_path":"/tmp/x"}',
    300,
    "/tmp/pr-review-228.md",
  );
  assert.match(
    text,
    /Target: <code>\/tmp\/pr-review-228\.md<\/code> \(outside project dirs\)/,
  );
  // No target → no target line.
  const plain = formatPermissionRequest("Bash", "{}", 300);
  assert.ok(!plain.includes("outside project dirs"));
});

test("registering without a prompt message id keeps the flow resolvable", async () => {
  // When the Telegram API send of the prompt fails, the gateway registers
  // the request with message_id undefined so the expiry deny still fires
  // and the pending entry still resolves. Keywords from the user stay
  // unbound (isPromptBoundReply rejects them) instead of leaking as chat
  // prompts — pin the state shape that contract relies on.
  const mgr = new TelegramPermissionManager();
  mgr.registerPending(
    42,
    { tool_use_id: "tu-1", tool_name: "Bash", message_id: undefined },
    () => {},
    50,
  );
  const pending = mgr.getPending(42);
  assert.ok(pending);
  assert.equal(pending.tool_use_id, "tu-1");
  assert.equal(pending.message_id, undefined);
  const resolved = await mgr.resolvePending(42, "deny", makeFakeTarget());
  assert.equal(resolved?.decision, "deny");
  assert.equal(mgr.getPending(42), null);
  mgr.cleanup();
  // The reply-binding guard is the load-bearing check that keeps decision
  // keywords swallowed when the prompt never reached the chat: with no
  // registered message id every reply is unbound, so the keyword must not
  // resolve the gate and must not fall through to the chat queue.
  assert.equal(isPromptBoundReply(undefined, undefined), false);
  assert.equal(isPromptBoundReply(undefined, 123), false);
  assert.equal(isPromptBoundReply(123, 123), true);
  assert.equal(isPromptBoundReply(123, 456), false);
});
