// Static tests for the mailbox pane's safeAliasText() (#1011): the
// shipped classic-script helper is extracted by exact bytes and
// evaluated, like payloadText.test.ts, so the test pins the code
// that actually ships in public/mailboxPanel.js.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");

async function loadSafeAliasText() {
  const src = await readFile(join(PUB, "mailboxPanel.js"), "utf8");
  const start = src.indexOf("function safeAliasText(");
  assert.ok(start >= 0, "safeAliasText must exist in mailboxPanel.js");
  let depth = 0;
  for (let i = src.indexOf("{", start); i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}") {
      depth--;
      if (depth === 0) {
        const fn = new Function("return (" + src.slice(start, i + 1) + ");");
        return fn() as (v: unknown, dflt?: string) => string;
      }
    }
  }
  throw new Error("safeAliasText closing brace not found");
}

test("safeAliasText strips bidi/format controls from peer aliases (#1011)", async () => {
  const safeAliasText = await loadSafeAliasText();
  assert.equal(safeAliasText("bad\u202e\u200bnode", "—"), "badnode");
  assert.equal(safeAliasText("a\u061cb\u{E0020}c", "—"), "abc");
  assert.equal(safeAliasText("gpu-node", "—"), "gpu-node");
  assert.equal(safeAliasText("节点-01", "—"), "节点-01");
});

test("safeAliasText strip set stays in sync with the shared denylist (#1011)", async () => {
  // Same first/last codepoint of every Rust format_control range as
  // ts-ipc/tui/sanitize.test.ts, plus the caller-owned Cc/Zl/Zp
  // spots: deleting any range from the mailbox copy must fail here,
  // not just the sampled codepoints above.
  const safeAliasText = await loadSafeAliasText();
  const boundaries: Array<[number, number]> = [
    [0x00ad, 0x00ad],
    [0x0600, 0x0605],
    [0x061c, 0x061c],
    [0x06dd, 0x06dd],
    [0x070f, 0x070f],
    [0x0890, 0x0891],
    [0x08e2, 0x08e2],
    [0x180e, 0x180e],
    [0x200b, 0x200f],
    [0x202a, 0x202e],
    [0x2060, 0x206f],
    [0xfeff, 0xfeff],
    [0xfff9, 0xfffb],
    [0x110bd, 0x110bd],
    [0x110cd, 0x110cd],
    [0x13430, 0x1343f],
    [0x1bca0, 0x1bca3],
    [0x1d173, 0x1d17a],
    [0xe0001, 0xe0001],
    [0xe0020, 0xe007f],
    [0x0000, 0x001f],
    [0x007f, 0x009f],
    [0x2028, 0x2029],
  ];
  for (const [first, last] of boundaries) {
    for (const cp of [first, last]) {
      const ch = String.fromCodePoint(cp);
      assert.equal(
        safeAliasText(`a${ch}b`, "—"),
        "ab",
        `U+${cp.toString(16)} must be stripped by safeAliasText`,
      );
    }
  }
});

test("safeAliasText falls back when nothing survives and bounds length", async () => {
  const safeAliasText = await loadSafeAliasText();
  assert.equal(safeAliasText("\u202e\u200b", "—"), "—");
  assert.equal(safeAliasText("", "unknown_peer"), "unknown_peer");
  assert.equal(safeAliasText(undefined, "—"), "—");
  assert.equal([...safeAliasText("x".repeat(80), "—")].length, 64);
});
