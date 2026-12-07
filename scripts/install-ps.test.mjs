// PowerShell installer regression tests — `node --test scripts/install-ps.test.mjs`
//
// The root installer and its helper module are PowerShell, invisible to every
// TS compiler, and the two script hosts diverge where it hurts: under Windows
// PowerShell 5.1 a native command's stderr becomes a terminating
// NativeCommandError that redirection alone does not suppress, so the health
// round-trip's warn-never-fail contract aborted the whole installer mid-update
// (#926 round-1 review). These cases parse the scripts with every host
// present on the machine and drive the pure helpers through scratch fixtures,
// so a host divergence surfaces at push time instead of mid-update on a live
// daemon. Without any PowerShell the file reports a skip with the reason
// (#826). Everything runs against scratch dirs — no real ~/.kervan, no live
// service, no UAC prompt.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const COMMON_PS1 = path.join(
  REAL_ROOT,
  "deploy",
  "windows",
  "install-common.ps1",
);

const tmpDirs = [];
after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function makeScratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-install-ps-"));
  tmpDirs.push(dir);
  return dir;
}

/** Windows PowerShell exists only on Windows; pwsh 7 may exist anywhere. */
function findHosts() {
  const hosts = [];
  const candidates =
    process.platform === "win32" ? ["powershell.exe", "pwsh"] : ["pwsh"];
  for (const exe of candidates) {
    const probe = spawnSync(
      exe,
      ["-NoProfile", "-Command", "$PSVersionTable.PSVersion.ToString()"],
      {
        encoding: "utf8",
        timeout: 30_000,
      },
    );
    if (probe.status === 0) {
      hosts.push({ exe, version: probe.stdout.trim() });
    }
  }
  return hosts;
}

const HOSTS = findHosts();
const SKIP =
  HOSTS.length === 0 ? "no PowerShell host found on this machine" : null;
const hostTest = (name, fn) =>
  test(name, SKIP ? { skip: SKIP } : {}, () => {
    for (const host of HOSTS) fn(host);
  });

// The stderr pin exists because Windows PowerShell 5.x diverges from pwsh
// (native stderr is terminating there under $ErrorActionPreference='Stop').
// Running it on whatever hosts happen to exist would let a pwsh-only machine
// report green while the regression returned, so it demands a 5.x host and
// skips with the reason otherwise (#927 round-2 review).
const FIVE_X = HOSTS.filter((host) => host.version.startsWith("5."));
const SKIP_51 =
  SKIP ??
  (FIVE_X.length === 0
    ? "no Windows PowerShell 5.x host present — the stderr pin needs the divergent host"
    : null);
const test51 = (name, fn) =>
  test(name, SKIP_51 ? { skip: SKIP_51 } : {}, () => {
    for (const host of FIVE_X) fn(host);
  });

/**
 * Writes a scratch harness.ps1 that mimics the installer's context (global
 * $ErrorActionPreference='Stop', the Write-* and Fail helpers, the dot-sourced
 * helper module) and runs `body` inside it.
 */
function runHarness(host, scratch, body, { stdin } = {}) {
  const stubs = [
    'function Write-Step([string]$m) { Write-Host "[*] $m" }',
    'function Write-Ok([string]$m)   { Write-Host "[OK] $m" }',
    'function Write-Warn([string]$m) { Write-Host "[!] $m" }',
    'function Fail([string]$m)       { Write-Host "[X] $m"; exit 1 }',
    `$ErrorActionPreference = 'Stop'`,
  ];
  const harness = [
    ...stubs,
    `. '${COMMON_PS1.replace(/'/g, "''")}'`,
    body,
  ].join("\r\n");
  const file = path.join(
    scratch,
    `harness-${Math.random().toString(36).slice(2)}.ps1`,
  );
  fs.writeFileSync(file, harness, "utf8");
  return spawnSync(
    host.exe,
    ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", file],
    {
      encoding: "utf8",
      input: stdin,
      timeout: 90_000,
    },
  );
}

describe("install.ps1 PowerShell helpers", () => {
  hostTest("scripts parse with zero errors under every host", (host) => {
    const scratch = makeScratch();
    const files = [
      path.join(REAL_ROOT, "install.ps1"),
      COMMON_PS1,
      path.join(REAL_ROOT, "deploy", "windows", "install.ps1"),
    ];
    const body = `
$files = @(${files.map((f) => `'${f.replace(/'/g, "''")}'`).join(", ")})
foreach ($f in $files) {
  $tokens = $null; $errors = $null
  [System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$tokens, [ref]$errors) | Out-Null
  Write-Output ("{0}:{1}" -f (Split-Path -Leaf $f), $errors.Count)
}`;
    const run = runHarness(host, scratch, body);
    assert.equal(run.status, 0, run.stderr);
    for (const file of files) {
      const parsed = run.stdout
        // pwsh on POSIX hosts emits LF lines; Windows hosts CRLF.
        .split(/\r?\n/)
        .find((line) => line === `${path.basename(file)}:0`);
      assert.ok(parsed, `expected ${path.basename(file)}:0 in:\n${run.stdout}`);
    }
  });

  hostTest(
    "deps stamp: current/corrupt/missing vs the lockfile hash",
    (host) => {
      const scratch = makeScratch();
      const stamp = path.join(scratch, "stamp").replace(/'/g, "''");
      const cases = [
        {
          label: "current",
          body: `Set-Content -Path '${stamp}' -Value 'ABCD1234' -Encoding ASCII
if (Test-DepsStampCurrent '${stamp}' 'ABCD1234') { Write-Output 'STAMP=CURRENT' } else { Write-Output 'STAMP=STALE' }`,
          want: "STAMP=CURRENT",
        },
        {
          label: "corrupt",
          body: `Set-Content -Path '${stamp}' -Value 'DEADBEEF' -Encoding ASCII
if (Test-DepsStampCurrent '${stamp}' 'ABCD1234') { Write-Output 'STAMP=CURRENT' } else { Write-Output 'STAMP=STALE' }`,
          want: "STAMP=STALE",
        },
        {
          label: "missing",
          body: `if (Test-DepsStampCurrent '${stamp}.absent' 'ABCD1234') { Write-Output 'STAMP=CURRENT' } else { Write-Output 'STAMP=STALE' }`,
          want: "STAMP=STALE",
        },
      ];
      for (const { label, body, want } of cases) {
        const run = runHarness(host, scratch, body);
        assert.equal(run.status, 0, run.stderr);
        assert.ok(
          run.stdout.includes(want),
          `${label}: expected ${want} under ${host.version}, got:\n${run.stdout}`,
        );
      }
    },
  );

  test51(
    "Wait-DaemonHealth: stderr-writing failure polls never abort (PS 5.1 pin)",
    (host) => {
      const scratch = makeScratch();
      const stub = path.join(scratch, "stub-health.js");
      // Mimics runHealthCommand: the not-ready cases go to stderr, exit non-zero.
      fs.writeFileSync(
        stub,
        "console.error('x No running daemon found');\nprocess.exit(1);\n",
      );
      const body = `Wait-DaemonHealth -BundlePath '${stub.replace(/'/g, "''")}' -TimeoutSec 3
Write-Output 'HEALTH-SURVIVED'`;
      const run = runHarness(host, scratch, body);
      assert.equal(
        run.status,
        0,
        `installer aborted on a not-ready poll:\n${run.stdout}\n${run.stderr}`,
      );
      assert.ok(run.stdout.includes("did not pass within"), run.stdout);
      assert.ok(run.stdout.includes("HEALTH-SURVIVED"), run.stdout);
    },
  );

  hostTest(
    "Wait-DaemonHealth: a healthy round-trip passes through visibly",
    (host) => {
      const scratch = makeScratch();
      const stub = path.join(scratch, "stub-healthy.js");
      fs.writeFileSync(
        stub,
        "console.log('stub-healthy');\nprocess.exit(0);\n",
      );
      const body = `Wait-DaemonHealth -BundlePath '${stub.replace(/'/g, "''")}' -TimeoutSec 10
Write-Output 'HEALTH-SURVIVED'`;
      const run = runHarness(host, scratch, body);
      assert.equal(run.status, 0, run.stderr);
      assert.ok(run.stdout.includes("stub-healthy"), run.stdout);
      assert.ok(run.stdout.includes("HEALTH-SURVIVED"), run.stdout);
    },
  );

  hostTest(
    "self-elevation offer: -NonInteractive returns before the loop guard or any prompt",
    (host) => {
      const scratch = makeScratch();
      const body = `
$env:KERVAN_INSTALL_SELF_ELEVATED = '1'  # poisoned env must not matter here
Offer-SelfElevatedRerun -LockedPath 'X.exe' -ScriptPath 'S.ps1' -BoundParameters @{} -NonInteractive
Write-Output 'OFFER-RETURNED'`;
      const run = runHarness(host, scratch, body, { stdin: "y\r\n" });
      assert.equal(run.status, 0, run.stdout + run.stderr);
      assert.ok(run.stdout.includes("OFFER-RETURNED"), run.stdout);
      assert.ok(
        !run.stdout.includes("holds the binary lock"),
        "must not even warn under -NonInteractive",
      );
    },
  );

  hostTest(
    "self-elevation offer: declining falls back without launching anything",
    (host) => {
      const scratch = makeScratch();
      const body = `
Offer-SelfElevatedRerun -LockedPath 'X.exe' -ScriptPath 'S.ps1' -BoundParameters @{ ForceDeps = $false }
Write-Output 'DECLINE-RETURNED'
Write-Output ("CHILDENV={0}" -f $env:KERVAN_INSTALL_SELF_ELEVATED)`;
      const run = runHarness(host, scratch, body, { stdin: "n\r\n" });
      assert.equal(run.status, 0, run.stdout + run.stderr);
      assert.ok(run.stdout.includes("holds the binary lock"), run.stdout);
      assert.ok(run.stdout.includes("DECLINE-RETURNED"), run.stdout);
      assert.ok(!run.stdout.includes("Relaunching this installer"), run.stdout);
      // The guard variable must stay unset in the process that declines —
      // asserted where it is actually mutated (the harness), not in the Node
      // parent, whose env a child can never touch (#927 round-2 review).
      assert.ok(
        run.stdout.includes("CHILDENV=") && !run.stdout.includes("CHILDENV=1"),
        `harness env leaked after a decline:\n${run.stdout}`,
      );
    },
  );

  hostTest(
    "self-elevation offer: the loop guard fails instead of re-offering forever",
    (host) => {
      const scratch = makeScratch();
      const body = `
$env:KERVAN_INSTALL_SELF_ELEVATED = '1'
Offer-SelfElevatedRerun -LockedPath 'X.exe' -ScriptPath 'S.ps1' -BoundParameters @{}
Write-Output 'UNREACHABLE'`;
      const run = runHarness(host, scratch, body, { stdin: "y\r\n" });
      assert.equal(run.status, 1, run.stdout + run.stderr);
      assert.ok(
        run.stdout.includes("re-launched for self-elevation"),
        run.stdout,
      );
      assert.ok(!run.stdout.includes("Relaunching this installer"), run.stdout);
      assert.ok(!run.stdout.includes("UNREACHABLE"), run.stdout);
    },
  );
});
