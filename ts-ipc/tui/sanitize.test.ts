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
import {
  sanitizeAlias,
  sanitizeDetail,
  sanitizeTerminalText,
} from "./sanitize.js";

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

describe("sanitizeAlias/sanitizeDetail (#1011, mirrors Rust alias_sanitize)", () => {
  // First/last codepoint of every Rust format_control denylist range.
  const BOUNDARIES: Array<[number, number]> = [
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
  ];

  it("strips every denylist boundary codepoint", () => {
    for (const [first, last] of BOUNDARIES) {
      for (const cp of [first, last]) {
        const ch = String.fromCodePoint(cp);
        assert.equal(
          sanitizeDetail(`a${ch}b`),
          "ab",
          `U+${cp.toString(16)} must be stripped`,
        );
      }
    }
  });

  it("keeps just-outside-boundary neighbours", () => {
    const owned = (cp: number) =>
      BOUNDARIES.some(([f, l]) => cp >= f && cp <= l);
    // Caller-owned extras (Cc, Zl/Zp) are stripped by sanitizeDetail
    // even though they sit outside the shared Cf list — the Rust
    // predicate test pins them as not-format-controls at that layer.
    const callerOwned = (cp: number) =>
      cp <= 0x1f ||
      (cp >= 0x7f && cp <= 0x9f) ||
      cp === 0x2028 ||
      cp === 0x2029;
    for (const [first, last] of BOUNDARIES) {
      for (const cp of [first - 1, last + 1]) {
        if (cp < 0x20 || owned(cp) || callerOwned(cp)) continue;
        const ch = String.fromCodePoint(cp);
        assert.equal(
          sanitizeDetail(`a${ch}b`),
          `a${ch}b`,
          `U+${cp.toString(16)} must survive`,
        );
      }
    }
  });

  it("strips Cc controls and Zl/Zp separators", () => {
    assert.equal(sanitizeAlias("nod\u0007e\u001b-x"), "node-x");
    assert.equal(sanitizeDetail("a\u2028b\u2029c\u0085d"), "abcd");
  });

  it("trims, falls back to unknown-node, and truncates at 64 code points", () => {
    assert.equal(sanitizeAlias("  gpu-node  "), "gpu-node");
    assert.equal(sanitizeAlias("   \u202e\u200b "), "unknown-node");
    assert.equal(sanitizeAlias(""), "unknown-node");
    assert.equal(sanitizeAlias("x".repeat(80)).length, 64);
    const astral = sanitizeAlias("\u{1f600}".repeat(70));
    assert.equal([...astral].length, 64);
  });

  it("preserves legitimate unicode aliases", () => {
    assert.equal(sanitizeAlias("n\u0153ud-01"), "n\u0153ud-01");
    assert.equal(sanitizeAlias("\u8282\u70b9-01"), "\u8282\u70b9-01");
    assert.equal(sanitizeAlias("gpu-node_01.local"), "gpu-node_01.local");
  });

  it("coerces a malformed null field instead of throwing", () => {
    const nullAlias = null as unknown as string;
    const nullDetail = null as unknown as string;
    assert.equal(sanitizeAlias(nullAlias), "unknown-node");
    assert.equal(sanitizeDetail(nullDetail), "");
  });

  it("sanitizeDetail strips only: no trim, fallback, or truncation", () => {
    assert.equal(sanitizeDetail("  a\u202eb  "), "  ab  ");
    assert.equal(sanitizeDetail(""), "");
    assert.equal(sanitizeDetail("y".repeat(200)).length, 200);
  });
});
