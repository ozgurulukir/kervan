import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { completer, getFileCompletions } from "./completions.js";

function withTempTree(run: (dir: string) => void): void {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-completions-"));
  const previous = process.cwd();
  try {
    fs.mkdirSync(path.join(dir, "src", "sub"), { recursive: true });
    fs.writeFileSync(path.join(dir, "src", "config.ts"), "");
    fs.writeFileSync(path.join(dir, "src", "other.txt"), "");
    process.chdir(dir);
    run(dir);
  } finally {
    process.chdir(previous);
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

describe("CLI file completions (#1514)", () => {
  it("completes a backslash-separated partial path", () => {
    withTempTree(() => {
      assert.deepEqual(getFileCompletions("src\\co"), ["src/config.ts"]);
    });
  });

  it("triggers file completion for a backslash token without a dot", () => {
    withTempTree(() => {
      assert.deepEqual(completer("open src\\co"), [
        ["src/config.ts"],
        "src\\co",
      ]);
    });
  });

  it("completes a backslash-separated @attachment path", () => {
    withTempTree(() => {
      assert.deepEqual(completer("attach @src\\co"), [
        ["@src/config.ts"],
        "@src\\co",
      ]);
    });
  });

  it("suffixes backslash-completed directories with a separator", () => {
    withTempTree(() => {
      assert.deepEqual(getFileCompletions("src\\su"), ["src/sub/"]);
    });
  });

  it("completes nested and mixed-separator backslash paths", () => {
    withTempTree(() => {
      fs.writeFileSync(path.join("src", "sub", "config.ts"), "");
      fs.writeFileSync(path.join("src", "sub", "nested.txt"), "");
      assert.deepEqual(getFileCompletions("src\\sub\\co"), [
        "src/sub/config.ts",
      ]);
      assert.deepEqual(getFileCompletions("src/sub\\ne"), [
        "src/sub/nested.txt",
      ]);
      assert.deepEqual(getFileCompletions("src\\sub/co"), [
        "src/sub/config.ts",
      ]);
    });
  });

  it("keeps forward-slash completion working", () => {
    withTempTree(() => {
      assert.deepEqual(getFileCompletions("src/co"), ["src/config.ts"]);
      assert.deepEqual(getFileCompletions("sr"), ["src/"]);
      assert.deepEqual(getFileCompletions("src\\zzz"), []);
    });
  });
});
