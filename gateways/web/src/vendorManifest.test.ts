import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { PUBLIC_DIR } from "./staticServe.js";

interface VendorManifestEntry {
  size: number;
  sha256: string;
}

describe("public/vendor MANIFEST.json integrity", () => {
  const vendorDir = path.join(PUBLIC_DIR, "vendor");
  const manifestPath = path.join(vendorDir, "MANIFEST.json");

  test("MANIFEST.json lists every vendor file with matching size and sha256", () => {
    assert.ok(
      fs.existsSync(manifestPath),
      `Missing vendor manifest at ${manifestPath}`,
    );

    const manifest = JSON.parse(
      fs.readFileSync(manifestPath, "utf-8"),
    ) as Record<string, VendorManifestEntry>;

    const diskFiles = fs
      .readdirSync(vendorDir)
      .filter((name) => name !== "MANIFEST.json")
      .sort();

    const manifestKeys = Object.keys(manifest).sort();
    assert.deepEqual(
      manifestKeys,
      diskFiles,
      "MANIFEST.json keys must match files in public/vendor/ exactly",
    );

    for (const file of diskFiles) {
      const entry = manifest[file];
      const buf = fs.readFileSync(path.join(vendorDir, file));
      const actualSha = crypto.createHash("sha256").update(buf).digest("hex");

      assert.equal(
        entry.size,
        buf.length,
        `${file}: size mismatch (manifest=${entry.size}, actual=${buf.length})`,
      );
      assert.equal(
        entry.sha256,
        actualSha,
        `${file}: sha256 mismatch (manifest=${entry.sha256}, actual=${actualSha})`,
      );
    }
  });
});
