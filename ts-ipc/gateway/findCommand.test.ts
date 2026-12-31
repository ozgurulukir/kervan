import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { handleGatewayFind } from "./commands/find.js";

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
