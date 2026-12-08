import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  createDaemonConfigLogger,
  isWorkspaceUntrustedError,
  logDaemonConfigAlignment,
  parseTrustDecision,
} from "./trustCard.js";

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

describe("logDaemonConfigAlignment (#938)", () => {
  test("logs daemon config path and warns on split KERVAN_HOME", () => {
    const infos: string[] = [];
    const warns: string[] = [];
    const log = {
      info: (m: string) => void infos.push(m),
      warn: (m: string) => void warns.push(m),
    };
    logDaemonConfigAlignment(
      {
        config_path: "C:\\ProgramData\\kervan\\home\\.kervan\\config.json",
        kervan_home: "C:\\ProgramData\\kervan\\home\\.kervan",
      },
      "C:\\Users\\op\\.kervan",
      log,
    );
    assert.equal(infos.length, 1);
    assert.match(infos[0], /ProgramData.*config\.json/);
    assert.equal(warns.length, 1);
    assert.match(warns[0], /split KERVAN_HOME/);

    const alignedWarns: string[] = [];
    logDaemonConfigAlignment(
      {
        config_path: "/home/op/.kervan/config.json",
        kervan_home: "/home/op/.kervan",
      },
      "/home/op/.kervan",
      { info: () => {}, warn: (m: string) => void alignedWarns.push(m) },
    );
    assert.equal(alignedWarns.length, 0);
  });

  test("case sensitivity follows target platform and createDaemonConfigLogger deduplicates repeats", () => {
    const posixWarns: string[] = [];
    logDaemonConfigAlignment(
      { config_path: "/Var/kervan/config.json", kervan_home: "/Var/kervan" },
      "/var/kervan",
      { info: () => {}, warn: (m: string) => void posixWarns.push(m) },
      "linux",
    );
    assert.equal(posixWarns.length, 1);

    const winWarns: string[] = [];
    logDaemonConfigAlignment(
      {
        config_path: "C:\\Kervan\\config.json",
        kervan_home: "C:\\Kervan",
      },
      "c:\\kervan",
      { info: () => {}, warn: (m: string) => void winWarns.push(m) },
      "win32",
    );
    assert.equal(winWarns.length, 0);

    const logger = createDaemonConfigLogger("linux");
    const infos: string[] = [];
    const log = { info: (m: string) => void infos.push(m), warn: () => {} };
    logger(
      {
        config_path: "/home/op/.kervan/config.json",
        kervan_home: "/home/op/.kervan",
      },
      "/home/op/.kervan",
      log,
    );
    logger(
      {
        config_path: "/home/op/.kervan/config.json",
        kervan_home: "/home/op/.kervan",
      },
      "/home/op/.kervan",
      log,
    );
    logger(
      { config_path: "/other/config.json", kervan_home: "/other" },
      "/home/op/.kervan",
      log,
    );
    assert.equal(infos.length, 2);
  });
});
