import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { securePrivateFile } from "./security.js";

describe("securePrivateFile", () => {
  test("restricts permissions of existing private file to 0o600", (t) => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "sec-test-"));
    const filePath = path.join(tmpDir, "secret.txt");

    t.after(() => {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });

    // Create file with open permissions (e.g., 0o666)
    fs.writeFileSync(filePath, "sensitive token", { mode: 0o666 });

    securePrivateFile(filePath);

    if (process.platform !== "win32") {
      const stats = fs.statSync(filePath);
      assert.equal(stats.mode & 0o777, 0o600);
    }
  });

  test("handles non-existent files gracefully without throwing", (t) => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "sec-test-"));
    const filePath = path.join(tmpDir, "does-not-exist.txt");

    t.after(() => {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });

    assert.doesNotThrow(() => {
      securePrivateFile(filePath);
    });
  });

  test("catches and ignores filesystem errors when chmod fails", (t) => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "sec-test-"));
    const filePath = path.join(tmpDir, "secret.txt");

    t.after(() => {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });

    fs.writeFileSync(filePath, "sensitive token");

    t.mock.method(fs, "chmodSync", () => {
      throw new Error("EPERM: operation not permitted");
    });

    assert.doesNotThrow(() => {
      securePrivateFile(filePath);
    });
  });
});
