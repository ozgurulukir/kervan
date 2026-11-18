import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  PendingPermissionTracker,
  derivePermissionRule,
  isPermissionDecision,
} from "./permissionGate.js";

describe("isPermissionDecision", () => {
  test("accepts exactly the daemon's decision vocabulary", () => {
    for (const d of ["allow", "allow_always", "deny"]) {
      assert.equal(isPermissionDecision(d), true, d);
    }
  });

  test("refuses everything else (unknown decisions fail closed)", () => {
    for (const d of [
      "ALLOW",
      "allowAlways",
      "always",
      "",
      "allow; rm -rf",
      42,
      null,
      undefined,
    ]) {
      assert.equal(isPermissionDecision(d), false, String(d));
    }
  });
});

describe("derivePermissionRule", () => {
  test("derives a strict tool-name rule from the pending ask", () => {
    assert.equal(derivePermissionRule("Bash"), "Bash");
    assert.equal(derivePermissionRule("FileWrite"), "FileWrite");
    assert.equal(derivePermissionRule(" web_fetch "), "web_fetch");
  });

  test("refuses wildcard or rule-syntax tool names", () => {
    // A browser-supplied string must never mint a blanket/wildcard grant.
    for (const t of [
      "Bash(git *)", // rule syntax
      "Bash(*)",
      "*", // bare wildcard
      "Bash *",
      "Bash; rm",
      'Bash"',
      "tool\nname",
      "",
      "   ",
      42,
      null,
      undefined,
    ]) {
      assert.equal(derivePermissionRule(t as never), null, String(t));
    }
  });

  test("refuses implausible lengths", () => {
    assert.equal(derivePermissionRule("x".repeat(65)), null);
    assert.equal(derivePermissionRule("x".repeat(64)), "x".repeat(64));
  });
});

describe("PendingPermissionTracker", () => {
  test("records and takes daemon permission asks", () => {
    const t = new PendingPermissionTracker();
    t.record("tu_1", "Bash");
    assert.equal(t.size, 1);
    const taken = t.take("tu_1");
    assert.deepEqual(taken, { toolName: "Bash" });
    assert.equal(t.size, 0);
    assert.equal(t.take("tu_1"), null); // consumed once
  });

  test("ignores malformed ids and tool names", () => {
    const t = new PendingPermissionTracker();
    t.record("", "Bash");
    t.record(42, "Bash");
    t.record("tu_2", "");
    t.record("tu_3", 42);
    t.record(null, undefined);
    assert.equal(t.size, 0);
  });

  test("evicts the oldest entry past the cap", () => {
    const t = new PendingPermissionTracker(2);
    t.record("a", "A");
    t.record("b", "B");
    t.record("c", "C");
    assert.equal(t.size, 2);
    assert.equal(t.take("a"), null); // oldest evicted
    assert.equal(t.take("b")?.toolName, "B");
    assert.equal(t.take("c")?.toolName, "C");
  });

  test("re-recording an id refreshes without growing the map", () => {
    const t = new PendingPermissionTracker(2);
    t.record("a", "A");
    t.record("a", "A2");
    assert.equal(t.size, 1);
    assert.equal(t.take("a")?.toolName, "A2");
  });
});
