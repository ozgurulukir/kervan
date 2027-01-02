import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  handleGatewayFind,
  MAX_FIND_LIMIT,
  parseFindLimit,
} from "./commands/find.js";

const ESC = "\x1b";
const fmt = {
  bold: (s: string) => s,
  italic: (s: string) => s,
  code: (s: string) => `\`${s}\``,
  codeBlock: (s: string) => s,
  link: (s: string) => s,
  header: (s: string) => s,
  bullet: (s: string) => s,
  escape: (s: string) => s,
  truncate: (s: string) => s,
  maxOutputLength: 4000,
} as any;
const errors = (prefix: string, detail: string) => `${prefix}: ${detail}`;

function hostileClient() {
  return {
    async request(method: string) {
      assert.equal(method, "unifiedSearch");
      return {
        count: 1,
        results: [
          {
            kind: "memory",
            badge: `[MEMORY]${ESC}]52;c;AAAA\x07${ESC}[2J\u202e`,
            title: `Innocent title${ESC}]52;c;evil\x07${ESC}[31m\u200b forged`,
            project: `proj${ESC}[2J\u202e`,
            reference: `ref${ESC}]8;;https://evil.com\x1b\\x${ESC}[2K`,
            score: 0.5,
            snippet: `snippet${ESC}]52;c;BBBB\x07${ESC}P1$q"p\x1b\\ text`,
            freshness_badge: `fresh${ESC}[2J\u200b`,
            locality: {
              Remote: {
                node_urn: "urn:peer",
                node_alias: `peer${ESC}[2J`,
                owner_pubkey_hex: "00",
              },
            },
          },
        ],
      };
    },
  } as any;
}

describe("/find gateway sanitization (#1521)", () => {
  test("handleGatewayFind sanitizes hostile unified-search hit fields", async () => {
    const out = await handleGatewayFind("query", hostileClient(), fmt, errors);

    assert.ok(!out.includes(`${ESC}]52`), out);
    assert.ok(!out.includes(`${ESC}[2J`), out);
    assert.ok(!out.includes(`${ESC}[31m`), out);
    assert.ok(!out.includes(`${ESC}[2K`), out);
    assert.ok(!out.includes(`${ESC}P`), out);
    assert.ok(!out.includes("\u202e"), out);
    assert.ok(!out.includes("\u200b"), out);
    assert.ok(!out.includes(ESC), out);
    assert.ok(out.includes("[MEMORY]"), out);
    assert.ok(out.includes("Innocent title"), out);
    assert.ok(out.includes("snippet"), out);
    assert.ok(out.includes("fresh"), out);
  });
});

function capturingClient() {
  const calls: Array<{ method: string; params: Record<string, unknown> }> = [];
  const client = {
    async request(method: string, params: Record<string, unknown>) {
      calls.push({ method, params });
      return { count: 0, results: [] };
    },
  } as any;
  return { client, calls };
}

function rejectingClient() {
  return {
    async request() {
      assert.fail("invalid --limit must not reach the daemon");
    },
  } as any;
}

describe("/find --limit validation (#1528)", () => {
  test("accepts valid positive --limit in space and equals forms", async () => {
    const { client, calls } = capturingClient();
    await handleGatewayFind("foo --limit 7", client, fmt, errors);
    await handleGatewayFind("bar --limit=12", client, fmt, errors);
    await handleGatewayFind("baz --limit 1", client, fmt, errors);

    assert.equal(calls.length, 3);
    assert.equal(calls[0].params.query, "foo");
    assert.equal(calls[0].params.limit, 7);
    assert.equal(calls[1].params.query, "bar");
    assert.equal(calls[1].params.limit, 12);
    assert.equal(calls[2].params.limit, 1);
  });

  test("clamps positive integers above MAX_FIND_LIMIT to daemon max", async () => {
    const { client, calls } = capturingClient();
    await handleGatewayFind("foo --limit 50", client, fmt, errors);
    await handleGatewayFind("bar --limit=9999", client, fmt, errors);

    assert.equal(calls.length, 2);
    assert.equal(calls[0].params.limit, MAX_FIND_LIMIT);
    assert.equal(calls[1].params.limit, MAX_FIND_LIMIT);
  });

  test("rejects negative, trailing-junk, zero, missing, non-digit, and unsafe huge --limit", async () => {
    const badInputs = [
      "foo --limit -3",
      "foo --limit=-3",
      "foo --limit 5abc",
      "foo --limit=5abc",
      "foo --limit 5.9",
      "foo --limit 0",
      "foo --limit=0",
      "foo --limit 00",
      "foo --limit abc",
      "foo --limit",
      "foo --limit=",
      "foo --limit 99999999999999999999999",
      "foo --limit=99999999999999999999999",
      "foo --limit 1e5",
      "foo --limit 1e20",
      "--limit -3",
    ];

    for (const input of badInputs) {
      const out = await handleGatewayFind(
        input,
        rejectingClient(),
        fmt,
        errors,
      );
      assert.match(out, /^Invalid --limit:/, input);
      assert.match(out, /Usage:/, input);
    }
  });

  test("parseFindLimit handles boundaries directly", () => {
    assert.equal(parseFindLimit("1"), 1);
    assert.equal(parseFindLimit("20"), 20);
    assert.equal(parseFindLimit("21"), MAX_FIND_LIMIT);
    assert.equal(parseFindLimit("0"), null);
    assert.equal(parseFindLimit("-3"), null);
    assert.equal(parseFindLimit("5abc"), null);
    assert.equal(parseFindLimit("99999999999999999999999"), null);
    assert.equal(parseFindLimit(""), null);
  });
});
