import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { VENDOR_ASSETS, VENDOR_STYLES } from "./assets";

const here = path.dirname(fileURLToPath(import.meta.url));
const vendorDir = path.resolve(here, "../../../gateways/web/public/vendor");

interface VendorManifestEntry {
  size: number;
  sha256: string;
}

describe("vendored asset manifest integrity", () => {
  it("MANIFEST.json lists every vendor file with matching size and sha256", () => {
    const manifestPath = path.join(vendorDir, "MANIFEST.json");
    expect(fs.existsSync(manifestPath)).toBe(true);
    const manifest = JSON.parse(
      fs.readFileSync(manifestPath, "utf8"),
    ) as Record<string, VendorManifestEntry>;

    const diskFiles = fs
      .readdirSync(vendorDir)
      .filter((name) => name !== "MANIFEST.json")
      .sort();
    expect(Object.keys(manifest).sort()).toEqual(diskFiles);

    for (const file of diskFiles) {
      const entry = manifest[file];
      const bytes = fs.readFileSync(path.join(vendorDir, file));
      const sha256 = crypto.createHash("sha256").update(bytes).digest("hex");
      expect(entry?.size, `${file}: size`).toBe(bytes.length);
      expect(entry?.sha256, `${file}: sha256`).toBe(sha256);
    }
  });

  it("UI loader assets cover the manifest exactly", () => {
    const manifest = JSON.parse(
      fs.readFileSync(path.join(vendorDir, "MANIFEST.json"), "utf8"),
    ) as Record<string, VendorManifestEntry>;
    const used = [
      ...Object.values(VENDOR_ASSETS).map((asset) => asset.file),
      ...Object.values(VENDOR_STYLES),
    ].sort();
    expect(used).toEqual(Object.keys(manifest).sort());
  });
});
