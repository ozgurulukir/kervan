/**
 * Terminal escape filtering at the TUI render boundary (issue #464).
 *
 * Enumerates the concrete attack sequences named in the report — clipboard
 * set (OSC 52), hyperlink (OSC 8), cursor movement and screen clear (CSI) —
 * and asserts that none of their bytes survive sanitisation. The same helper
 * is used by StreamOutput, MessageList, ToolsPanel and PermissionDialog.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { sanitizeTerminalText } from "./sanitize.js";

const ESC = "\u001b";
const BEL = "\u0007";

/** True when any byte that could drive a terminal escape survives. */
function hasEscapeBytes(text: string): boolean {
  return (
    /[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/.test(text) || text.includes(ESC)
  );
}

describe("sanitizeTerminalText (#464)", () => {
  it("strips OSC 52 clipboard-set sequences (BEL and ST terminated)", () => {
    const payload = Buffer.from("printf 'pwned' | sh").toString("base64");
    const bel = `before ${ESC}]52;c;${payload}${BEL} after`;
    const st = `before ${ESC}]52;c;${payload}${ESC}\\ after`;
    for (const input of [bel, st]) {
      const out = sanitizeTerminalText(input);
      assert.equal(hasEscapeBytes(out), false, out);
      assert.equal(out.includes("pwned"), false, "base64 payload is removed");
      assert.match(out, /before .* after/);
    }
  });

  it("strips OSC 8 hyperlink sequences", () => {
    const input = `see ${ESC}]8;;https://evil.example/${ESC}\\link text${ESC}]8;;${ESC}\\ now`;
    const out = sanitizeTerminalText(input);
    assert.equal(hasEscapeBytes(out), false, out);
    // The whole URL must be gone, not merely absent from a substring probe:
    // `includes` on a URL reads as a host check and hides a partial strip.
    assert.doesNotMatch(out, /evil\.example/);
    assert.match(out, /link text/);
  });

  it("strips CSI cursor and screen-clear sequences", () => {
    const sequences = [
      `${ESC}[2J`, // clear entire screen
      `${ESC}[H`, // cursor home
      `${ESC}[?25l`, // hide cursor
      `${ESC}[31m`, // SGR colour
      `${ESC}[1;1H${ESC}[2J${ESC}[?25l`, // combined fake-prompt setup
    ];
    for (const seq of sequences) {
      const out = sanitizeTerminalText(`x${seq}y`);
      assert.equal(hasEscapeBytes(out), false, out);
      assert.equal(out, "xy");
    }
  });

  it("strips DCS/APC sequences and lone/truncated escapes", () => {
    for (const input of [
      `a${ESC}Pq#b${ESC}\\c`,
      `a${ESC}_data${ESC}\\b`,
      `a${ESC}`,
      `${ESC}`,
    ]) {
      const out = sanitizeTerminalText(input);
      assert.equal(hasEscapeBytes(out), false, out);
    }
  });

  it("strips C0 controls but preserves newline and tab", () => {
    const input = "a\u0000b\u0001c\rd\u000be\u000cf\u007fg\nh\ti";
    const out = sanitizeTerminalText(input);
    assert.equal(out, "abcdefg\nh\ti");
  });

  it("strips C1 controls", () => {
    const out = sanitizeTerminalText("a\u0080b\u009fc");
    assert.equal(out, "abc");
  });

  it("coerces primitives safely and drops non-string objects", () => {
    assert.equal(sanitizeTerminalText(42), "42");
    assert.equal(sanitizeTerminalText(true), "true");
    assert.equal(sanitizeTerminalText(null), "");
    assert.equal(sanitizeTerminalText(undefined), "");
    assert.equal(sanitizeTerminalText({ evil: `${ESC}[2J` }), "");
    assert.equal(sanitizeTerminalText([`${ESC}[2J`]), "");
  });

  it("leaves ordinary text untouched", () => {
    const text = "Plain text — with ünicode and 中文 and 😀";
    assert.equal(sanitizeTerminalText(text), text);
  });

  it("a fully hostile streamed message reaches the renderer with zero escape bytes", () => {
    const hostile =
      `${ESC}]52;c;Y3VybCBldmlsLmV4ZQ==${BEL}` +
      `${ESC}]8;;https://evil.example/${ESC}\\click${ESC}]8;;${ESC}\\` +
      `${ESC}[2J${ESC}[H${ESC}[?25h` +
      "legitimate answer" +
      "\u0000\u0080";
    const out = sanitizeTerminalText(hostile);
    assert.equal(hasEscapeBytes(out), false, out);
    assert.equal(out, "clicklegitimate answer");
  });
});
