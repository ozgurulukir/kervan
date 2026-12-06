/**
 * TUI smartui degradation at the render boundary (#889).
 *
 * A ` ```smartui ` fence is a web-only rich-UI payload. The TUI cannot render it,
 * so `renderTuiText` degrades it to readable text before the terminal sanitizer
 * runs. These cases pin both halves of the pipeline: the fence is converted (no
 * raw JSON reaches the screen) and terminal escape bytes are still stripped.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { renderTuiText } from "./renderText.js";

const ESC = "\u001b";
const SMARTUI_METRICS = [
  "```smartui",
  '{ "type": "metrics", "items": [ { "label": "PR", "value": "3" } ] }',
  "```",
].join("\n");

describe("renderTuiText (#889)", () => {
  it("converts a smartui fence to readable text with no raw JSON", () => {
    const out = renderTuiText(SMARTUI_METRICS);
    assert.match(out, /PR: 3/);
    assert.doesNotMatch(out, /\{\s*"/, out);
    assert.doesNotMatch(out, /smartui/, out);
  });

  it("still strips terminal escapes after conversion", () => {
    // The escapes ride on their own line AFTER the closing fence: a fence
    // closes only when nothing but whitespace follows it on the line
    // (CommonMark, and exactly what the web renderer accepts), so junk glued
    // to the fence leaves it open — and open means fallback, never raw JSON.
    const out = renderTuiText(`${SMARTUI_METRICS}\n${ESC}[31m`);
    assert.match(out, /PR: 3/);
    assert.equal(out.includes(ESC), false, out);
  });

  it("passes plain text through unchanged", () => {
    const text = "Plain text — with ünicode and 中文 and 😀";
    assert.equal(renderTuiText(text), text);
  });
});
