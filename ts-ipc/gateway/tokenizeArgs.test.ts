// #1308 item 2 — tokenizeArgs escaped-space handling + regressions.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { tokenizeArgs } from "./commandBridge.js";

describe("tokenizeArgs (#1308)", () => {
  it("escaped space outside quotes joins one token", () => {
    assert.deepEqual(tokenizeArgs("a\\ b c"), ["a b", "c"]);
    assert.deepEqual(tokenizeArgs("\\ leading"), [" leading"]);
    assert.deepEqual(tokenizeArgs("trailing\\ "), ["trailing "]);
  });

  it("quoted content is preserved verbatim", () => {
    assert.deepEqual(tokenizeArgs('"a b" c'), ["a b", "c"]);
    assert.deepEqual(tokenizeArgs("'a b' c"), ["a b", "c"]);
  });

  it("escaped quote stays quoted text (#1291 regression)", () => {
    assert.deepEqual(tokenizeArgs('"a \\"b\\" c" d'), ['a "b" c', "d"]);
  });

  it("unclosed quote consumes the rest (no throw)", () => {
    assert.deepEqual(tokenizeArgs('foo "bar baz'), ["foo", "bar baz"]);
  });

  it("unquoted Windows path backslashes are preserved", () => {
    assert.deepEqual(tokenizeArgs("C:\\Users\\me\\file.txt --flag"), [
      "C:\\Users\\me\\file.txt",
      "--flag",
    ]);
  });
});
