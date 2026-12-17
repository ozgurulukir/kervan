import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  MIN_MASTER_TOKEN_LENGTH,
  SESSION_TTL_MS,
  assertMasterTokenStrength,
  createAuthGate,
  createSessionCredential,
  isValidToken,
  loadExpectedToken,
  verifySessionCredential,
} from "./authSession.js";
import { createAuthThrottle } from "./authThrottle.js";

const MASTER = "master-token-0123456789abcdef";
const OTHER = "other-token-0123456789abcdef";
const NOW = 1_700_000_000_000;

describe("web gateway master token strength (#1199)", () => {
  test("configured weak tokens fail loudly with remediation", () => {
    for (const weak of [
      "short",
      "a".repeat(MIN_MASTER_TOKEN_LENGTH),
      "has whitespace inside a long token",
      "abcd ".repeat(6),
    ]) {
      assert.throws(
        () => assertMasterTokenStrength(weak, "KERVAN_WEB_TOKEN"),
        /too weak.*at least 24.*openssl rand -hex 32/,
        weak,
      );
    }
  });

  test("a strong configured token passes through unchanged", () => {
    assert.equal(assertMasterTokenStrength(MASTER, "web.token"), MASTER);
  });

  test("loadExpectedToken prefers env, then config, then a fresh 256-bit token", () => {
    assert.equal(
      loadExpectedToken({
        env: { KERVAN_WEB_TOKEN: MASTER },
        load: () => ({}),
      }),
      MASTER,
    );
    assert.equal(
      loadExpectedToken({
        env: {},
        load: () => ({ web: { token: MASTER } }),
      }),
      MASTER,
    );
    assert.equal(
      loadExpectedToken({
        env: {},
        load: () => ({}),
        randomBytes: (size) => Buffer.alloc(size, 7),
      }),
      "07".repeat(32),
    );
  });

  test("weak configured values throw; a corrupt config falls back to a fresh token", () => {
    assert.throws(
      () =>
        loadExpectedToken({
          env: {},
          load: () => ({ web: { token: "weak" } }),
        }),
      /web\.token is too weak/,
    );
    assert.throws(
      () =>
        loadExpectedToken({
          env: { KERVAN_WEB_TOKEN: "short" },
          load: () => ({ web: { token: MASTER } }),
        }),
      /KERVAN_WEB_TOKEN is too weak/,
    );
    assert.equal(
      loadExpectedToken({
        env: {},
        load: () => {
          throw new Error("corrupt config");
        },
        randomBytes: (size) => Buffer.alloc(size, 3),
      }),
      "03".repeat(32),
    );
  });

  test("master token comparison is length-safe and null-safe", () => {
    assert.equal(isValidToken(MASTER, MASTER), true);
    assert.equal(isValidToken(`${MASTER}x`, MASTER), false);
    assert.equal(isValidToken(MASTER.slice(1), MASTER), false);
    assert.equal(isValidToken("", MASTER), false);
    assert.equal(isValidToken(null, MASTER), false);
    assert.equal(isValidToken(undefined, MASTER), false);
  });
});

describe("derived expiring session credential (#1199)", () => {
  test("a minted credential has the signed v1 shape and verifies", () => {
    const credential = createSessionCredential(MASTER, NOW);
    assert.match(credential, /^v1\.\d+\.[0-9a-f]{32}\.[0-9a-f]{64}$/);
    assert.equal(verifySessionCredential(credential, MASTER, NOW), true);
    assert.equal(verifySessionCredential(credential, MASTER, NOW + 1), true);
    assert.equal(
      verifySessionCredential(credential, MASTER, NOW + SESSION_TTL_MS - 1),
      true,
    );
  });

  test("expiry is inclusive of the deadline and rejects a stale credential", () => {
    const credential = createSessionCredential(MASTER, NOW);
    assert.equal(
      verifySessionCredential(credential, MASTER, NOW + SESSION_TTL_MS),
      false,
    );
    const stale = createSessionCredential(MASTER, NOW, 1);
    assert.equal(verifySessionCredential(stale, MASTER, NOW + 2), false);
    const immediate = createSessionCredential(MASTER, NOW, 0);
    assert.equal(verifySessionCredential(immediate, MASTER, NOW), false);
  });

  test("a credential never equals or carries the master token", () => {
    const credential = createSessionCredential(MASTER, NOW);
    assert.notEqual(credential, MASTER);
    assert.equal(credential.includes(MASTER), false);
    assert.equal(verifySessionCredential(MASTER, MASTER, NOW), false);
    assert.equal(verifySessionCredential("", MASTER, NOW), false);
    assert.equal(verifySessionCredential(null, MASTER, NOW), false);
  });

  test("tampering with version, expiry, nonce or signature fails closed", () => {
    const credential = createSessionCredential(MASTER, NOW);
    const [version, expiry, nonce, signature] = credential.split(".");
    const flipped = (hex: string) =>
      (hex[0] === "0" ? "1" : "0") + hex.slice(1);
    for (const tampered of [
      `v2.${expiry}.${nonce}.${signature}`,
      `${version}.${Number(expiry) + 1}.${nonce}.${signature}`,
      `${version}.${expiry}.${flipped(nonce)}.${signature}`,
      `${version}.${expiry}.${nonce}.${flipped(signature)}`,
      `${credential}.extra`,
      `${credential}x`,
      "not-a-credential",
      "v1.999999999999999999999.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.b".repeat(1),
    ]) {
      assert.equal(
        verifySessionCredential(tampered, MASTER, NOW),
        false,
        tampered.slice(0, 24),
      );
    }
  });

  test("a credential signed with a different master token is refused", () => {
    const foreign = createSessionCredential(OTHER, NOW);
    assert.equal(verifySessionCredential(foreign, MASTER, NOW), false);
    assert.equal(verifySessionCredential(foreign, OTHER, NOW), true);
  });

  test("each mint rotates the nonce", () => {
    const first = createSessionCredential(MASTER, NOW);
    const second = createSessionCredential(MASTER, NOW);
    assert.notEqual(first, second);
    assert.equal(verifySessionCredential(first, MASTER, NOW), true);
    assert.equal(verifySessionCredential(second, MASTER, NOW), true);
  });
});

describe("shared auth gate (#1199)", () => {
  test("master and session credentials are accepted only in their own slot", () => {
    let now = NOW;
    const gate = createAuthGate(MASTER, { nowMs: () => now });
    const credential = createSessionCredential(MASTER, NOW);
    assert.deepEqual(gate.authorize(MASTER, "master", "c1"), { ok: true });
    assert.deepEqual(gate.authorize(credential, "session", "c1"), { ok: true });
    assert.equal(gate.authorize(credential, "master", "c-bad1").ok, false);
    assert.equal(gate.authorize(MASTER, "session", "c-bad2").ok, false);
    assert.equal(gate.authorize(null, "session", "c-bad3").status, 401);
  });

  test("an expired session credential is a 401", () => {
    let now = NOW;
    const gate = createAuthGate(MASTER, { nowMs: () => now });
    const credential = createSessionCredential(MASTER, NOW, 100);
    now += 101;
    assert.deepEqual(gate.authorize(credential, "session", "c1"), {
      ok: false,
      status: 401,
    });
  });

  test("failures back off, lock out, report Retry-After and clear on success", () => {
    let now = NOW;
    const gate = createAuthGate(MASTER, {
      nowMs: () => now,
      throttle: createAuthThrottle({
        baseDelayMs: 1000,
        maxDelayMs: 1000,
        lockoutAfter: 3,
        lockoutMs: 5000,
      }),
    });
    assert.equal(gate.authorize("guess", "master", "c1").status, 401);
    assert.deepEqual(gate.authorize(MASTER, "master", "c1"), {
      ok: false,
      status: 429,
      retryAfterMs: 1000,
    });
    now += 1000;
    assert.equal(gate.authorize("guess", "master", "c1").status, 401);
    now += 1000;
    assert.equal(gate.authorize("guess", "master", "c1").status, 401);
    assert.deepEqual(gate.authorize(MASTER, "master", "c1"), {
      ok: false,
      status: 429,
      retryAfterMs: 5000,
    });
    now += 5001;
    assert.deepEqual(gate.authorize(MASTER, "master", "c1"), { ok: true });
    assert.equal(gate.authorize("guess", "master", "c1").status, 401);
  });

  test("one throttle instance is shared by gates on different surfaces", () => {
    const throttle = createAuthThrottle({
      baseDelayMs: 1000,
      nowMs: () => NOW,
    });
    const http = createAuthGate(MASTER, { throttle });
    const ws = createAuthGate(MASTER, { throttle });
    assert.equal(http.authorize("guess", "master", "same-client").status, 401);
    assert.equal(ws.authorize(MASTER, "master", "same-client").status, 429);
    assert.equal(ws.authorize(MASTER, "master", "other-client").ok, true);
  });
});
