// Non-admin unit tests for Windows per-user Scheduled Task helpers (#940)
// and PowerShell AST syntax checks across all deploy/windows scripts.

import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const helperPath = path.join(root, "deploy", "windows", "scheduled-task.ps1");
const NON_WINDOWS_REASON =
  "Windows-only PowerShell ScheduledTask helpers and parser checks";

function findPowerShell() {
  if (process.platform !== "win32") return null;
  for (const candidate of [
    "powershell.exe",
    "pwsh.exe",
    "pwsh",
    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
  ]) {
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
  const scriptDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-sched-"));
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

test("Resolve-WindowsInstallMode defaults to ScheduledTask on interactive desktops and preserves -RunAs", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const res = runScript(`
    $a = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $false -UserInteractive $true  -ServiceRegistered $false
    $b = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $false -UserInteractive $false -ServiceRegistered $false
    $c = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $true  -UserInteractive $true  -ServiceRegistered $false
    $d = Resolve-WindowsInstallMode -Mode MachineService -RunAsExplicit $false -UserInteractive $true  -ServiceRegistered $false
    $e = Resolve-WindowsInstallMode -Mode ScheduledTask  -RunAsExplicit $false -UserInteractive $false -ServiceRegistered $false
    Write-Output "$a|$b|$c|$d|$e"
  `);
  assert.equal(res.status, 0, res.stderr + res.stdout);
  assert.equal(
    res.stdout.trim().split(/\r?\n/).pop(),
    "ScheduledTask|MachineService|MachineService|MachineService|ScheduledTask",
  );
});

test("Resolve-WindowsInstallMode keeps an existing service in MachineService mode on an interactive upgrade (#943)", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  // A self-elevated re-run drops -Mode/-RunAs, so UserInteractive alone used
  // to pick ScheduledTask and die late with "service already exists".
  const res = runScript(`
    $a = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $false -UserInteractive $true  -ServiceRegistered $true
    $b = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $false -UserInteractive $true  -ServiceRegistered $false
    $c = Resolve-WindowsInstallMode -Mode Auto -RunAsExplicit $false -UserInteractive $false -ServiceRegistered $true
    $d = Resolve-WindowsInstallMode -Mode ScheduledTask -RunAsExplicit $false -UserInteractive $true -ServiceRegistered $true
    Write-Output "$a|$b|$c|$d"
  `);
  assert.equal(res.status, 0, res.stderr + res.stdout);
  assert.equal(
    res.stdout.trim().split(/\r?\n/).pop(),
    "MachineService|ScheduledTask|MachineService|ScheduledTask",
  );
});

test("New-KervanScheduledTaskSpec targets interactive limited logon without elevation", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const res = runScript(`
    $spec = New-KervanScheduledTaskSpec -ExePath 'C:\\Users\\alice\\.kervan\\bin\\kervan-core.exe' -LogonUser 'DOMAIN\\alice'
    Write-Output ("{0}|{1}|{2}|{3}|{4}|{5}" -f $spec.TaskName, $spec.Arguments, $spec.LogonType, $spec.RunLevel, $spec.TriggerAtLogOnUser, $spec.WorkingDirectory)
  `);
  assert.equal(res.status, 0, res.stderr + res.stdout);
  assert.equal(
    res.stdout.trim().split(/\r?\n/).pop(),
    "KervanDaemon|--daemon|Interactive|Limited|DOMAIN\\alice|C:\\Users\\alice\\.kervan\\bin",
  );
});

test("All Windows PowerShell installer scripts parse cleanly with zero AST errors", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const scripts = [
    "install.ps1",
    "deploy/windows/install.ps1",
    "deploy/windows/install-common.ps1",
    "deploy/windows/install-hardening.ps1",
    "deploy/windows/scheduled-task.ps1",
    "deploy/windows/uninstall.ps1",
    "deploy/windows/verify-install.ps1",
  ].map((rel) => psQuote(path.join(root, rel)));
  const res = runScript(`
    foreach ($f in @(${scripts.join(", ")})) {
      $tokens = $null; $errors = $null
      [System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$tokens, [ref]$errors) | Out-Null
      if ($errors.Count -gt 0) {
        throw ("Parse error in {0}: {1}" -f $f, ($errors -join '; '))
      }
    }
    Write-Output "PARSE_OK"
  `);
  assert.equal(res.status, 0, res.stderr + res.stdout);
  assert.match(res.stdout, /PARSE_OK/);
});
