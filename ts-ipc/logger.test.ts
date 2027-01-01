import { test } from "node:test";
import assert from "node:assert/strict";
import { createLogger, redactSensitiveText } from "./logger.js";

test("redacts credentials from diagnostic messages", () => {
  const result = redactSensitiveText(
    "Bearer abc123 api_key=sk-test-secret password: hunter2",
  );
  assert.equal(result.includes("abc123"), false);
  assert.equal(result.includes("sk-test-secret"), false);
  assert.equal(result.includes("hunter2"), false);
});

test("diagnostic logs go to stderr, leaving stdout for program output (#553)", () => {
  const savedLog = console.log;
  const savedErr = console.error;
  const stdout: string[] = [];
  const stderr: string[] = [];
  console.log = (...args: unknown[]) => stdout.push(args.map(String).join(" "));
  console.error = (...args: unknown[]) =>
    stderr.push(args.map(String).join(" "));
  try {
    createLogger("test").warn("corrupt config at /tmp/x");
  } finally {
    console.log = savedLog;
    console.error = savedErr;
  }
  assert.deepEqual(stdout, []);
  assert.equal(stderr.length, 1);
  assert.match(stderr[0], /corrupt config at \/tmp\/x/);
});

/**
 * Shared #465 test vectors. Mirrored verbatim in
 * `kervan-core/src/engine/security.rs` (`ISSUE_465_VECTORS`) — both the Rust
 * and the TypeScript redaction must fully mask every line. Legitimate
 * divergences are pinned by dedicated tests: the TS logger additionally
 * masks *bare* chat bot / app tokens by shape (no keyword prefix), while the
 * Rust side stays keyword/shape-rule driven.
 */
const ISSUE_465_VECTORS: Array<[string, string[]]> = [
  // Quoted JSON key and quoted value.
  [`{"api_key":"s3cr3t-Value-99"}`, ["s3cr3t"]],
  // Keyword with quoted value.
  [`api_key: "sk-live-Abc123Xyz789Def456Ghi"`, ["sk-live-Abc123"]],
  // Nested pair resolves in a single pass (span union).
  ["token: token: s3cr3tValue", ["s3cr3tValue"]],
  // Value containing `/`, `+` and `=` padding is not truncated.
  ["secret = base64+/AbC123==", ["base64+", "AbC123"]],
  // Env-style keyword-prefixed assignment with a `:` inside the value.
  [
    "TELEGRAM_BOT_TOKEN=123456:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
    ["AAHdqTcv"],
  ],
  // Bearer JWT (dots in the token).
  [
    "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sflKxwRJSMeKKF2QT4fwp",
    ["eyJzdWIi", "sflKxw"],
  ],
  // Basic-auth credentials.
  ["Authorization: Basic dXNlcjpodW50ZXIyMTM0NTY3OA==", ["dXNlcjpodW50ZXIy"]],
  // Credentials embedded in a URL (non-keyword key).
  [
    "url: https://user:hunter2@host.example.com/path/to/resource",
    ["hunter2", "user:"],
  ],
  // PEM private-key header plus body.
  [
    "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/yGWybXQG4Fw5uSxsZgT6uTimHiQr",
    ["MIIEpAIBAAKCAQEA0Z3VS5JJ"],
  ],
  // Quoted value with separator-adjacent quote.
  [`password="p@ssw0rd-123"`, ["p@ssw0rd-123"]],
  // Pre-existing credential shapes stay masked.
  ["token: ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghij", ["ghp_ABCDEFGH"]],
  ["key: sk-abcdefghijklmnopqrstuv", ["sk-abcdefghij"]],
];

test("redacts the shared issue #465 vector set (single pass, span union)", () => {
  for (const [line, forbidden] of ISSUE_465_VECTORS) {
    const out = redactSensitiveText(line);
    for (const fragment of forbidden) {
      assert.ok(
        !out.includes(fragment),
        `fragment "${fragment}" survived for ${line}: ${out}`,
      );
    }
  }
});

test("masks a nested pair in a single pass without a second call", () => {
  // The TS mirror of the Rust single-pass pin: the span union resolves the
  // nesting inside ONE redactSensitiveText call — the tail of the inner pair
  // used to survive a single pass (the pre-#465 non-overlapping .replace).
  const out = redactSensitiveText("token: token: s3cr3tValue");
  assert.ok(!out.includes("s3cr3tValue"), out);
});

test("leaves prose with colons and plain URLs untouched", () => {
  for (const line of [
    "time: 12:30",
    "https://a.b/c:d",
    "note: this is fine",
    "see key: value above",
  ]) {
    assert.equal(redactSensitiveText(line), line, `over-masked ${line}`);
  }
});

test("masks bare chat bot tokens by shape without a keyword prefix (TS-only rule)", () => {
  const telegram = redactSensitiveText(
    "auth as 123456789:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsawX failed",
  );
  assert.ok(!telegram.includes("AAHdqTcv"), telegram);
});

test("masks bare Telegram tokens of real 33/34/36-char lengths (#1496)", () => {
  // The real token suffix is 34 chars (as in mask.test.ts); 33 and 36+ also
  // occur. The old `{35}\b` shape missed every length except exactly 35.
  const suffix34 = "AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";
  assert.equal(suffix34.length, 34);
  for (const suffix of [
    suffix34.slice(0, 33),
    suffix34,
    suffix34 + "X",
    suffix34 + "Xy9_-AbCdEfA",
  ]) {
    const out = redactSensitiveText(`auth as 123456789:${suffix} failed`);
    assert.ok(!out.includes(suffix), out);
    assert.ok(!out.includes("AAHdqTcv"), out);
  }
});

test("masks bot-prefixed Telegram tokens in API URLs (#1496 follow-up)", () => {
  const suffix34 = "AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";
  for (const line of [
    `https://api.telegram.org/file/bot123456789:${suffix34}/doc.pdf`,
    `https://api.telegram.org/bot123456789:${suffix34}/getMe`,
  ]) {
    const out = redactSensitiveText(line);
    assert.ok(!out.includes(suffix34), out);
    assert.ok(!out.includes("123456789"), out);
  }
  // The optional `bot` prefix must not widen the bare shape: a token-shaped
  // run embedded in a longer word, or with a 7/11-digit id, stays untouched.
  for (const line of [
    `robot123456789:${suffix34}`,
    `bot1234567:${suffix34}`,
    `bot12345678901:${suffix34}`,
  ]) {
    assert.equal(redactSensitiveText(line), line, `over-masked ${line}`);
  }
});

test("masks a bare PEM header without a body", () => {
  const out = redactSensitiveText(
    "cert dump: -----BEGIN OPENSSH PRIVATE KEY----- end",
  );
  assert.ok(!out.includes("BEGIN OPENSSH"), out);
  assert.ok(out.includes("cert dump:") && out.includes(" end"), out);
});

test("trims trailing prose punctuation off a pair span", () => {
  assert.equal(
    redactSensitiveText("set api_key=abc123; then deploy."),
    "set [REDACTED]; then deploy.",
  );
});

test("redaction is idempotent", () => {
  for (const line of [
    "api_key: api_key=s3cr3tValue",
    "Authorization: Bearer abcdefghijklmnopqrstuvwx",
    "no secrets here",
    "",
  ]) {
    const once = redactSensitiveText(line);
    assert.equal(redactSensitiveText(once), once, `not idempotent: ${line}`);
  }
});
