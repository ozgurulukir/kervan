import { test, describe } from "node:test";
import assert from "node:assert";
import fc from "fast-check";
import {
  formatForWhatsApp,
  splitMessage,
  formatToolUse,
  formatError,
} from "./formatter.js";

// ── Unit Tests ──

describe("formatForWhatsApp", () => {
  test("converts **bold** to *bold*", () => {
    assert.strictEqual(formatForWhatsApp("**hello**"), "*hello*");
  });

  test("converts *italic* to _italic_", () => {
    assert.strictEqual(formatForWhatsApp("*hello*"), "_hello_");
  });

  test("preserves _italic_ as-is", () => {
    assert.strictEqual(formatForWhatsApp("_hello_"), "_hello_");
  });

  test("preserves code blocks", () => {
    const input = '```js\nconsole.log("hi");\n```';
    assert.strictEqual(formatForWhatsApp(input), input);
  });

  test("preserves inline code", () => {
    assert.strictEqual(
      formatForWhatsApp("use `npm install`"),
      "use `npm install`",
    );
  });

  test("handles mixed formatting", () => {
    assert.strictEqual(
      formatForWhatsApp("**bold** and *italic*"),
      "*bold* and _italic_",
    );
  });
});

describe("splitMessage", () => {
  test("returns single chunk array containing empty string for empty input", () => {
    const result = splitMessage("");
    assert.deepStrictEqual(result, [""]);
  });

  test("uses default maxLength of 4000 when not specified", () => {
    const exact4000 = "a".repeat(4000);
    assert.deepStrictEqual(splitMessage(exact4000), [exact4000]);

    const length4001 = "a".repeat(4001);
    const chunks = splitMessage(length4001);
    assert.deepStrictEqual(chunks, ["a".repeat(4000), "a"]);
  });

  test("returns single chunk for messages shorter than or equal to maxLength", () => {
    const text = "Hello, WhatsApp!";
    assert.deepStrictEqual(splitMessage(text, 20), ["Hello, WhatsApp!"]);

    const exact = "a".repeat(10);
    assert.deepStrictEqual(splitMessage(exact, 10), [exact]);
  });

  test("splits at paragraph boundary (\\n\\n) when available within maxLength", () => {
    // "para1\n\npara2" where maxLength falls inside para2
    const para1 = "First paragraph here.";
    const para2 = "Second paragraph here is much longer.";
    const text = `${para1}\n\n${para2}`;
    // Limit to 30 chars: para1 + "\n\n" is 23 chars <= 30
    const chunks = splitMessage(text, 40);
    assert.strictEqual(chunks[0], `${para1}\n\n`);
    assert.strictEqual(chunks[1], para2);
    assert.strictEqual(chunks.join(""), text);
  });

  test("splits at line boundary (\\n) when no paragraph boundary exists within maxLength", () => {
    const line1 = "Line one text";
    const line2 = "Line two text long";
    const text = `${line1}\n${line2}`;
    // Limit to 20 chars: line1 + "\n" is 14 chars <= 20
    const chunks = splitMessage(text, 20);
    assert.strictEqual(chunks[0], `${line1}\n`);
    assert.strictEqual(chunks[1], line2);
    assert.strictEqual(chunks.join(""), text);
  });

  test("falls back to hard split when no paragraph or line break exists within maxLength", () => {
    const longWord = "abcdefghijklmnopqrstuvwxyz";
    const chunks = splitMessage(longWord, 10);
    assert.deepStrictEqual(chunks, ["abcdefghij", "klmnopqrst", "uvwxyz"]);
    assert.strictEqual(chunks.join(""), longWord);
  });

  test("handles multi-chunk splitting across complex text structures", () => {
    const text = [
      "Header Paragraph",
      "",
      "First bullet point in itemized list that is relatively long.",
      "Second bullet point in itemized list.",
      "",
      "A concluding paragraph at the very end of the document.",
    ].join("\n");

    const maxLen = 40;
    const chunks = splitMessage(text, maxLen);

    for (const chunk of chunks) {
      assert.ok(
        chunk.length <= maxLen,
        `Chunk length ${chunk.length} exceeds limit ${maxLen}`,
      );
    }
    assert.strictEqual(chunks.join(""), text);
  });
});

describe("formatToolUse", () => {
  test("prefixes with ⚡", () => {
    assert.strictEqual(formatToolUse("Bash"), "⚡ Bash");
  });
});

describe("formatError", () => {
  test("prefixes with ❌", () => {
    assert.strictEqual(
      formatError("RPC_ERROR", "timeout"),
      "❌ [RPC_ERROR] timeout",
    );
  });
});

// ── Property-Based Tests ──

// Feature: whatsapp-gateway, Property 5: Message splitting preserves content
describe("PBT: Property 5 — Message splitting preserves content", () => {
  /**
   * Validates: Requirements 7.4
   * All chunks ≤ maxLength, concatenation equals original.
   */
  test("all chunks ≤ maxLength and concatenation equals original", () => {
    fc.assert(
      fc.property(
        fc.string({ minLength: 1, maxLength: 12000 }),
        fc.integer({ min: 10, max: 4096 }),
        (text, maxLength) => {
          const chunks = splitMessage(text, maxLength);

          // Every chunk must be ≤ maxLength
          for (let i = 0; i < chunks.length; i++) {
            assert.ok(
              chunks[i].length <= maxLength,
              `chunk ${i} length ${chunks[i].length} exceeds maxLength ${maxLength}`,
            );
          }

          // Concatenation must equal original
          assert.strictEqual(chunks.join(""), text);
        },
      ),
      { numRuns: 200 },
    );
  });
});

// Feature: whatsapp-gateway, Property 3: Markdown-to-WhatsApp formatting conversion
describe("PBT: Property 3 — Markdown formatting", () => {
  /**
   * Validates: Requirements 7.1, 7.2, 7.3
   * **bold** → *bold*, *italic* → _italic_, code blocks preserved.
   */
  test("**bold** converts to *bold*", () => {
    // Generate words without *, _, or ` to avoid ambiguity
    const safeWord = fc
      .stringOf(
        fc.constantFrom(..."abcdefghijklmnopqrstuvwxyz0123456789 ".split("")),
        { minLength: 1, maxLength: 20 },
      )
      .filter((s) => s.trim().length > 0);

    fc.assert(
      fc.property(safeWord, (word) => {
        const input = `**${word}**`;
        const output = formatForWhatsApp(input);
        assert.strictEqual(output, `*${word}*`);
      }),
      { numRuns: 200 },
    );
  });

  test("*italic* converts to _italic_", () => {
    const safeWord = fc
      .stringOf(
        fc.constantFrom(..."abcdefghijklmnopqrstuvwxyz0123456789 ".split("")),
        { minLength: 1, maxLength: 20 },
      )
      .filter((s) => s.trim().length > 0);

    fc.assert(
      fc.property(safeWord, (word) => {
        const input = `*${word}*`;
        const output = formatForWhatsApp(input);
        assert.strictEqual(output, `_${word}_`);
      }),
      { numRuns: 200 },
    );
  });

  test("code blocks are preserved", () => {
    const safeCode = fc.stringOf(
      fc.constantFrom(
        ..."abcdefghijklmnopqrstuvwxyz0123456789 \n=;(){}[]".split(""),
      ),
      { minLength: 0, maxLength: 50 },
    );

    fc.assert(
      fc.property(safeCode, (code) => {
        const input = "```\n" + code + "\n```";
        const output = formatForWhatsApp(input);
        assert.strictEqual(output, input);
      }),
      { numRuns: 200 },
    );
  });
});
