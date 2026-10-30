import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { isWorkspaceUntrustedError, parseTrustDecision } from "./trustCard.js";

describe("isWorkspaceUntrustedError", () => {
  test("recognizes the daemon's structured deny payload", () => {
    const err = Object.assign(new Error("workspace trust gate: refusing…"), {
      data: {
        code: "workspace_untrusted",
        canonical_path: "/repo",
        path_sha256: "a".repeat(64),
        reason: "new",
        remediation: "kervan trust add '/repo'",
      },
    });
    const card = isWorkspaceUntrustedError(err);
    assert.ok(card, "structured deny must classify as a trust card");
    assert.equal(card.canonical_path, "/repo");
    assert.equal(card.reason, "new");
    assert.equal(card.path_sha256, "a".repeat(64));
  });

  test("generic failures keep the plain error path", () => {
    assert.equal(isWorkspaceUntrustedError(new Error("ECONNREFUSED")), null);
    assert.equal(isWorkspaceUntrustedError(null), null);
    assert.equal(
      isWorkspaceUntrustedError(
        Object.assign(new Error("x"), { data: { code: "session_busy" } }),
      ),
      null,
    );
    // A deny-shaped payload without the sentinel code is NOT a card.
    assert.equal(
      isWorkspaceUntrustedError(
        Object.assign(new Error("x"), { data: { canonical_path: "/repo" } }),
      ),
      null,
    );
  });
});

describe("parseTrustDecision", () => {
  test("maps the two grant scopes verbatim", () => {
    assert.equal(
      parseTrustDecision('{"action":"trustDecision","choice":"full"}'),
      "full",
    );
    assert.equal(
      parseTrustDecision('{"action":"trustDecision","choice":"read-only"}'),
      "read-only",
    );
  });

  test("deny is explicit and unknown input fails SAFE, not open", () => {
    assert.equal(
      parseTrustDecision('{"action":"trustDecision","choice":"deny"}'),
      "deny",
    );
    // Enter / garbage / a forged grant name all resolve to deny.
    assert.equal(
      parseTrustDecision('{"action":"trustDecision","choice":"yes"}'),
      "deny",
    );
    assert.equal(
      parseTrustDecision('{"action":"trustDecision","choice":"FULL"}'),
      "deny",
    );
    assert.equal(parseTrustDecision('{"action":"trustDecision"}'), "deny");
    assert.equal(parseTrustDecision("not json"), null, "not a decision");
    assert.equal(
      parseTrustDecision('{"action":"submit","prompt":"hi"}'),
      null,
      "unrelated action keeps the card waiting",
    );
  });
});
