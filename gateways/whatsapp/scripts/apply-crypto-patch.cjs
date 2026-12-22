/**
 * WhatsApp crypto patch lockstep (issue #609 item 3).
 *
 * Three versions must move together; any bump can silently break the
 * handshake until the patches are regenerated:
 *   - @whiskeysockets/baileys 7.2.4  (gateways/whatsapp/package.json)
 *   - libsignal 7.0.1                (root package.json `overrides`)
 *   - the two patches in gateways/whatsapp/patches/ (baileys + libsignal),
 *     applied by patch-package through this postinstall script.
 *
 * The 7.2.1 -> 7.2.4 bump regenerated the baileys patch (libsignal
 * unchanged). The 7.0.2 -> 7.2.1 bump regenerated both patches
 * (#1179): upstream now declares libsignal ^7.0.1, and libsignal 7
 * ships both CJS and ESM crypto builds, so the patch covers dist/cjs
 * and dist/esm. The override stays an exact pin instead of upstream's
 * range: a floating libsignal could resolve
 * a different build layout with no manifest change, and the patches would
 * silently stop applying — the mismatch this script exists to prevent. Even
 * if the override is later widened, keep its rationale here and regenerate
 * both patches in the same commit as any libsignal change.
 *
 * The shim copies in patches/_sources/ are the source of truth: copy them
 * into node_modules, then `npx patch-package` both packages.
 * `allowScripts.kervan-whatsapp` in the root package.json is what permits
 * this postinstall under npm 11+.
 */
const { createCipheriv, createDecipheriv } = require("node:crypto");
const { spawnSync } = require("node:child_process");
const path = require("node:path");
const fs = require("node:fs");

function nativeAesWorks() {
  try {
    const key = Buffer.alloc(32, 1);
    const iv = Buffer.alloc(16, 2);
    const cipher = createCipheriv("aes-256-cbc", key, iv);
    const encrypted = Buffer.concat([cipher.update("kervan"), cipher.final()]);
    const decipher = createDecipheriv("aes-256-cbc", key, iv);
    const decrypted = Buffer.concat([
      decipher.update(encrypted),
      decipher.final(),
    ]);
    return decrypted.toString() === "kervan";
  } catch {
    return false;
  }
}

if (nativeAesWorks() && process.env.KERVAN_FORCE_PATCH !== "1") {
  console.log(
    "[crypto-patch] Native AES is working; skipping Baileys/libsignal patches.",
  );
  process.exit(0);
}

// patch-package resolves the app root by walking up from its cwd and then
// looks for node_modules there. Under npm workspaces the patched deps
// (baileys, libsignal) are hoisted to the workspace root, so we must run
// with cwd = workspace root and a patch dir relative to that root.
// Set KERVAN_FORCE_PATCH=1 to exercise this path on healthy hardware.
let workspaceRoot = path.resolve(__dirname, "..");
while (workspaceRoot !== path.dirname(workspaceRoot)) {
  const rootPkg = path.join(workspaceRoot, "package.json");
  if (fs.existsSync(rootPkg)) {
    try {
      const p = JSON.parse(fs.readFileSync(rootPkg, "utf8"));
      if (p.workspaces) break;
    } catch {}
  }
  workspaceRoot = path.dirname(workspaceRoot);
}
const pkgDir = path.resolve(__dirname, "..");
const patchDir = path.join(path.relative(workspaceRoot, pkgDir), "patches");

// patch-package is not idempotent: re-applying to an already-patched tree
// fails and would abort npm install. Both patches are applied by the same
// invocation, so the Baileys shim is a reliable "already patched" marker.
// Baileys 7.2.4 still installs at lib/Utils/_aes_cbc_shim.js.
const baileysShim = path.join(
  workspaceRoot,
  "node_modules",
  "@whiskeysockets",
  "baileys",
  "lib",
  "Utils",
  "_aes_cbc_shim.js",
);
if (fs.existsSync(baileysShim)) {
  console.log(
    "[crypto-patch] Patches already applied; skipping patch-package.",
  );
  process.exit(0);
}

const patchPackage = require.resolve("patch-package", { paths: [__dirname] });

console.warn(
  "[crypto-patch] Applying Baileys/libsignal patches (root: %s)...",
  workspaceRoot,
);
const patchArgs = [patchPackage, "--patch-dir", patchDir];
if (process.env.KERVAN_FORCE_PATCH === "1") {
  // Force mode is the CI exercise path (#988): patch-package exits 0 on
  // warnings (and even errors, off CI) by default, so a version-drift
  // warning would stay green. Fail on either, by exit code alone. Scoped
  // to force mode so production installs keep today's tolerant behaviour.
  patchArgs.push("--error-on-fail", "--error-on-warn");
}
const result = spawnSync(process.execPath, patchArgs, {
  cwd: workspaceRoot,
  stdio: "inherit",
});
process.exit(result.status ?? 1);
