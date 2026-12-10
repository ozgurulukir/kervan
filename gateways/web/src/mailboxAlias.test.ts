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

test("safeAliasText falls back when nothing survives and bounds length", async () => {
  const safeAliasText = await loadSafeAliasText();
  assert.equal(safeAliasText("\u202e\u200b", "—"), "—");
  assert.equal(safeAliasText("", "unknown_peer"), "unknown_peer");
  assert.equal(safeAliasText(undefined, "—"), "—");
  assert.equal([...safeAliasText("x".repeat(80), "—")].length, 64);
});
