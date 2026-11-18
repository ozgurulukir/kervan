import { test } from "node:test";
import assert from "node:assert/strict";
import {
  isSecretKey,
  looksLikeSecret,
  maskSecret,
  maskSecretValues,
} from "./mask.js";

const LONG_SECRET = "s3cr3t-Value-long Enough-123456"; // 31 chars

test("maskSecret reveals at most four characters and only for long values", () => {
  // A 9-char secret renders as a FULL mask (the pre-#465 helper revealed 8
  // of 9 characters).
  const nine = maskSecret("p@ssw0rd!");
  assert.equal(nine, "*********");
  assert.ok(!nine.includes("p@"), nine);

  // 12 chars is the reveal threshold: exactly 2 per side.
  const twelve = maskSecret("abcdefghijkl");
  assert.equal(twelve, "ab********kl");

  // Longer values still reveal only 4 characters total.
  const masked = maskSecret(LONG_SECRET);
  assert.equal(
    masked,
    LONG_SECRET.slice(0, 2) + "*".repeat(27) + LONG_SECRET.slice(-2),
  );
  assert.ok(!masked.includes("s3cr3t-Value-long"), masked);
});

test("maskSecret is idempotent without short-circuiting on the marker", () => {
  // No `includes("****")` bail-out: a secret containing stars is masked like
  // any other, and masking the mask is a fixed point.
  for (const value of [
    LONG_SECRET,
    "p@ssw0rd!",
    "abc****xyz",
    "12********OP",
    "**********",
    "",
    "*",
  ]) {
    const once = maskSecret(value);
    assert.equal(maskSecret(once), once, `not idempotent for ${value}`);
  }
  // A value that merely CONTAINS the old marker is still fully masked
  // (revealing only the 2+2 edge characters, never the starred run).
  const crafted = "my****secret";
  assert.equal(maskSecret(crafted), "my********et");
});

test("maskSecretValues masks by value shape, not only by property name", () => {
  const payload = {
    note: "sk-abcdefghijklmnopqrstuv",
    endpoint: "https://user:hunter2@host.example.com/db",
    digest: "a".repeat(32),
    plain: "claude-sonnet-4-20250514",
  };
  const masked = maskSecretValues(payload) as Record<string, string>;
  assert.ok(!masked.note!.includes("sk-abcdefghij"), masked.note);
  assert.ok(!masked.endpoint!.includes("hunter2"), masked.endpoint);
  assert.ok(!masked.digest!.includes("aaaaaaaaaaaaaaaa"), masked.digest);
  assert.equal(masked.plain, "claude-sonnet-4-20250514");
});

test("maskSecretValues masks strings inside arrays under secret-named keys", () => {
  const masked = maskSecretValues({ tokens: ["p@ssw0rd-abc", "ok"] }) as {
    tokens: string[];
  };
  assert.ok(!masked.tokens[0].includes("p@ssw0rd"), masked.tokens[0]);
  // Short values under a secret-named key render as a full mask too.
  assert.equal(masked.tokens[1], "**");
});

test("maskSecretValues is idempotent over a masked tree", () => {
  const payload = {
    telegram: { token: "123456789:ABCDefghIJKlmnOPQ" },
    extra: { app_secret: "supersecretpassword", short_token: "short" },
    numeric: 12345,
  };
  const once = maskSecretValues(payload);
  assert.deepEqual(maskSecretValues(once), once);
});

test("isSecretKey covers the documented key vocabulary", () => {
  for (const key of [
    "api_key",
    "apiKey",
    "API-KEY",
    "token",
    "app_secret",
    "password",
  ]) {
    assert.ok(isSecretKey(key), key);
  }
  for (const key of ["model", "host", "allowedChatIds"]) {
    assert.ok(!isSecretKey(key), key);
  }
});

test("looksLikeSecret flags known credential shapes and rejects prose", () => {
  for (const value of [
    "sk-abcdefghijklmnopqrstuv",
    `ghp_${"A".repeat(36)}`,
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV",
    "123456789:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
    "https://user:hunter2@host.example.com/db",
  ]) {
    assert.ok(looksLikeSecret(value), value);
  }
  for (const value of [
    "claude-sonnet-4-20250514",
    "127.0.0.1:8080",
    "whatsapp",
  ]) {
    assert.ok(!looksLikeSecret(value), value);
  }
});
