// Non-admin unit tests for the Windows machine-root hardening helpers
// (#831). Drives `deploy/windows/install-hardening.ps1` through a real
// PowerShell host and asserts the read-only predicates. Every fixture is a
// temp dir under os.tmpdir() — NEVER C:\ProgramData\kervan.
//
// The ACL WRITE path (Assert-OrCreateHardenedMachineRoot) needs
// SeRestorePrivilege, so assertion 3 runs only with KERVAN_RUN_ACL_WRITE=1 on
// an elevated host; CI never sets the flag. On a non-Windows host there is no
// Windows ACL/owner/reparse semantics to check, so every case skips with a
// reason — never a silent pass.

import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const helperPath = path.join(
  root,
  "deploy",
  "windows",
  "install-hardening.ps1",
);

const NON_WINDOWS_REASON =
  "Windows-only ACL/owner/reparse semantics (no PowerShell on this platform)";

function findPowerShell() {
  if (process.platform !== "win32") return null;
  for (const candidate of ["powershell.exe", "pwsh.exe", "pwsh"]) {
    const probe = spawnSync(
      candidate,
      ["-NoProfile", "-NonInteractive", "-Command", "exit 0"],
      { encoding: "utf8" },
    );
    if (!probe.error && probe.status === 0) return candidate;
  }
  return null;
}

const HOST = findPowerShell();

const psQuote = (p) => `'${p.replace(/'/g, "''")}'`;

function runScript(body) {
  // Body is appended to a temp script that dot-sources the helper. The script
  // lives in its own temp dir, separate from the fixtures, so cleanup cannot
  // touch them.
  const scriptDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-ps-run-"));
  const file = path.join(scriptDir, "probe.ps1");
  const script = [
    "$ErrorActionPreference = 'Stop'",
    `. ${psQuote(helperPath)}`,
    body,
  ].join("\n");
  fs.writeFileSync(file, `${script}\n`);
  try {
    const res = spawnSync(
      HOST,
      [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        file,
      ],
      { encoding: "utf8" },
    );
    if (res.error) throw res.error;
    return res;
  } finally {
    fs.rmSync(scriptDir, { recursive: true, force: true });
  }
}

function lastToken(stdout) {
  const lines = stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  return (lines[lines.length - 1] ?? "").toLowerCase();
}

test("a freshly created temp dir is not a hardened machine root", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-harden-fresh-"));
  try {
    // Elevation-agnostic: a fresh dir inherits its parent DACL whether its
    // owner is the current user or BUILTIN\Administrators, so the "inherited
    // DACL is rejected" proof holds on non-admin and elevated hosts alike.
    const res = runScript(
      `if (Test-HardenedMachineRoot -Path ${psQuote(dir)}) { 'true' } else { 'false' }`,
    );
    assert.equal(res.status, 0, res.stderr);
    assert.equal(lastToken(res.stdout), "false");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a directory junction is a reparse point and never hardened", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const base = fs.mkdtempSync(
    path.join(os.tmpdir(), "kervan-harden-junction-"),
  );
  const target = path.join(base, "target");
  const link = path.join(base, "link");
  try {
    const body = [
      `New-Item -ItemType Directory -Force -Path ${psQuote(target)} | Out-Null`,
      `New-Item -ItemType Junction -Path ${psQuote(link)} -Target ${psQuote(target)} | Out-Null`,
      `$reparse = Test-ReparsePoint -Path ${psQuote(link)}`,
      `$hardened = Test-HardenedMachineRoot -Path ${psQuote(link)}`,
      `Write-Output ('REPARSE={0};HARDENED={1}' -f $reparse, $hardened)`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr);
    const out = res.stdout.toLowerCase();
    assert.match(out, /reparse=true/, "junction must be a reparse point");
    assert.match(out, /hardened=false/, "junction must not be hardened");
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("Assert-OrCreateHardenedMachineRoot round-trips on a fresh dir", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  if (process.env.KERVAN_RUN_ACL_WRITE !== "1") {
    return t.skip(
      "set KERVAN_RUN_ACL_WRITE=1 on an elevated host to exercise the ACL write path",
    );
  }
  const authority = runScript(
    "[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)",
  );
  if (!/true/i.test(authority.stdout)) {
    return t.skip("ACL write path needs SeRestorePrivilege (elevated host)");
  }
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-harden-write-"));
  const hardened = path.join(base, "hardened");
  try {
    const body = [
      `Assert-OrCreateHardenedMachineRoot -Path ${psQuote(hardened)}`,
      `if (Test-HardenedMachineRoot -Path ${psQuote(hardened)}) { 'true' } else { 'false' }`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr);
    assert.equal(
      lastToken(res.stdout),
      "true",
      "harden + assert must round-trip",
    );
  } finally {
    fs.rmSync(hardened, { recursive: true, force: true });
    fs.rmSync(base, { recursive: true, force: true });
  }
});
