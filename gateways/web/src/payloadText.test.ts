// Static tests for the mailbox pane's payloadText(). #770 moved it out of
// app.js into mailboxPanel.js — still a browser classic script with DOM deps,
// so we extract the exact shipped function bytes and evaluate them; build_envelope wraps
// payload as a real JSON OBJECT {"text": payload}, so the object form must
// unwrap exactly like the string form (single-key {"text": string} only).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");

async function loadPayloadText() {
  const src = await readFile(join(PUB, "mailboxPanel.js"), "utf8");
  const start = src.indexOf("function payloadText(m)");
  assert.ok(start >= 0, "payloadText must exist in mailboxPanel.js");
  // Bracket-match to the function's closing brace.
  let depth = 0;
  for (let i = src.indexOf("{", start); i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}") {
      depth--;
      if (depth === 0) {
        const fn = new Function("return (" + src.slice(start, i + 1) + ");");
        return fn() as (m: unknown) => string;
      }
    }
  }
  throw new Error("payloadText closing brace not found");
}

test("payloadText unwraps single-key object payloads (build_envelope form)", async () => {
  const payloadText = await loadPayloadText();
  assert.equal(payloadText({ payload: { text: "hi" } }), "hi");
  // String form still unwraps (cb57844 rule).
  assert.equal(payloadText({ payload: JSON.stringify({ text: "hi" }) }), "hi");
  // Plain strings pass through.
  assert.equal(payloadText({ payload: "plain note" }), "plain note");
  // Multi-key objects keep the raw JSON render so oversight fields stay visible.
  assert.equal(
    payloadText({ payload: { text: "hi", n: 1 } }),
    JSON.stringify({ text: "hi", n: 1 }, null, 2),
  );
  // Non-string text stays raw.
  assert.equal(
    payloadText({ payload: { text: 123 } }),
    JSON.stringify({ text: 123 }, null, 2),
  );
  // Arrays/empty stay on the existing paths.
  assert.equal(
    payloadText({ payload: [1, 2] }),
    JSON.stringify([1, 2], null, 2),
  );
  assert.equal(payloadText({ payload: null }), "(empty payload)");
  assert.equal(payloadText(undefined), "(empty payload)");
});
