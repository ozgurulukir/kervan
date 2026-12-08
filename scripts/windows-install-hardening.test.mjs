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
  // PATH candidates first, then the well-known installs: a win32 host ships
  // Windows PowerShell in System32, so a broken PATH is not a missing
  // prerequisite and must not read as one.
  const candidates = [
    "powershell.exe",
    "pwsh.exe",
    "pwsh",
    "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
    "C:\\Program Files\\PowerShell\\7\\pwsh.exe",
  ];
  for (const candidate of candidates) {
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

// The skip reason below is only true on a non-Windows host. On win32 a usable
// PowerShell is a platform feature (see findPowerShell's System32 fallback),
// so reaching this point means the host is broken — fail, never skip with a
// false reason (#826: a skip carries the true reason).
if (process.platform === "win32" && !HOST) {
  throw new Error(
    "win32 host: no usable PowerShell found on PATH or in System32/PowerShell 7; " +
      "cannot run the hardening predicate tests",
  );
}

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

test("a privileged-owned unhardened dir is hardened in place, not refused", (t) => {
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
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-harden-upgrade-"));
  const upgrade = path.join(base, "upgrade");
  try {
    // Rehearse a pre-#831 install: a dir owned by Administrators whose DACL
    // is still the inherited default. Ownership is what distinguishes our own
    // install from a squat, so this branch must harden in place — refusing
    // (with "delete it" as the remediation) would break every upgrade and
    // point at data loss.
    const body = [
      `New-Item -ItemType Directory -Force -Path ${psQuote(upgrade)} | Out-Null`,
      `icacls.exe ${psQuote(upgrade)} /setowner *S-1-5-32-544 | Out-Null`,
      `$inplace = Assert-OrCreateHardenedMachineRoot -Path ${psQuote(upgrade)}`,
      `if (Test-HardenedMachineRoot -Path ${psQuote(upgrade)}) { 'true' } else { 'false' }`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr);
    assert.equal(
      lastToken(res.stdout),
      "true",
      "privileged-owned unhardened root must be hardened in place",
    );
  } finally {
    fs.rmSync(upgrade, { recursive: true, force: true });
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("a junction child under an already-hardened root refuses the install", (t) => {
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
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-harden-plant-"));
  const root = path.join(base, "root");
  const target = path.join(base, "elsewhere");
  try {
    // A planted junction survives root hardening; LocalSystem would follow
    // it, so the child scan must fail the install and name the offender.
    const body = [
      `New-Item -ItemType Directory -Force -Path ${psQuote(target)} | Out-Null`,
      `Assert-OrCreateHardenedMachineRoot -Path ${psQuote(root)} | Out-Null`,
      `New-Item -ItemType Junction -Path ${psQuote(path.join(root, "home"))} -Target ${psQuote(target)} | Out-Null`,
      `try { Assert-OrCreateHardenedMachineRoot -Path ${psQuote(root)}; 'passed' } catch { 'refused: ' + $_.Exception.Message }`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr);
    assert.match(
      res.stdout.toLowerCase(),
      /refused: .*reparse point/,
      "junction child must refuse with a named remediation",
    );
  } finally {
    try {
      fs.rmSync(path.join(root, "home"), { force: true });
    } catch {
      // junction removal is best-effort; rmSync on base catches the rest
    }
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("Repair-OperatorWorkspaceAcl repairs legacy locked home/.kervan while keeping config.json off Users (#939)", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-acl-repair-"));
  const svcHome = path.join(base, "home");
  const svcKervan = path.join(svcHome, ".kervan");
  const svcWorkspace = path.join(svcKervan, "workspace");
  const cfgPath = path.join(svcKervan, "config.json");
  const artifact = path.join(svcWorkspace, "deliverable.txt");
  try {
    fs.mkdirSync(svcWorkspace, { recursive: true });
    fs.writeFileSync(cfgPath, '{"api_key":"secret"}\n');
    fs.writeFileSync(artifact, "operator deliverable\n");
    const body = [
      `$opSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value`,
      // Rehearse a legacy locked home/.kervan subtree (#939): inheritance disabled,
      // only SYSTEM + Admins (missing Users and missing operator SID). Keep
      // $opSid on $svcHome briefly to reset any explicit TEMP/CREATOR OWNER ACEs
      // down the subtree, then remove $opSid from $svcHome.
      `Invoke-Icacls ${psQuote(svcHome)} @('/inheritance:r', '/grant:r', '*S-1-5-18:(OI)(CI)F', '*S-1-5-32-544:(OI)(CI)F', "*\${opSid}:(OI)(CI)F", '/remove:g', '*S-1-5-32-545', '*S-1-5-11', '*S-1-1-0')`,
      `Invoke-Icacls ${psQuote(svcKervan)} @('/reset', '/t', '/q')`,
      // Ensure config.json starts readable by Users and $opSid so Repair-OperatorWorkspaceAcl
      // exercises its lock-down path cleanly without leaving an unlocked config.json.
      `Invoke-Icacls ${psQuote(cfgPath)} @('/grant', '*S-1-5-32-545:R', "*\${opSid}:R")`,
      `Invoke-Icacls ${psQuote(svcHome)} @('/remove:g', "*$opSid")`,
      `$beforeWs = Test-SidHasReadAccess -Path ${psQuote(svcWorkspace)} -Sid $opSid -RequireInherit`,
      `$report = Repair-OperatorWorkspaceAcl -ServiceHome ${psQuote(svcHome)} -ServiceKervanDir ${psQuote(svcKervan)} -WorkspaceDir ${psQuote(svcWorkspace)} -OperatorSid $opSid`,
      `$afterWs = Test-SidHasReadAccess -Path ${psQuote(svcWorkspace)} -Sid $opSid -RequireInherit`,
      `$afterArt = Test-SidHasReadAccess -Path ${psQuote(artifact)} -Sid $opSid`,
      `$cfgUsers = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid 'S-1-5-32-545'`,
      `$cfgOp = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid $opSid`,
      `Write-Output ("BEFORE={0};OPREAD={1};AFTERWS={2};AFTERART={3};CFGUSERS={4};CFGOP={5};COUNT={6}" -f $beforeWs, $report.OperatorReadable, $afterWs, $afterArt, $cfgUsers, $cfgOp, $report.RepairedPaths.Count)`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr + res.stdout);
    const out = res.stdout.toLowerCase();
    assert.match(out, /before=false/);
    assert.match(out, /opread=true/);
    assert.match(out, /afterws=true/);
    assert.match(out, /afterart=true/);
    assert.match(out, /cfgusers=false/);
    assert.match(out, /cfgop=false/);
    assert.match(out, /count=[1-9]/);
  } finally {
    // Restore current user FullControl on both directories (inheritable) and
    // inheritance-protected leaf files (e.g. locked config.json) before rmdir.
    spawnSync("icacls.exe", [
      base,
      "/grant",
      `${process.env.USERNAME}:(OI)(CI)F`,
      "/t",
      "/q",
    ]);
    spawnSync("icacls.exe", [
      base,
      "/grant",
      `${process.env.USERNAME}:F`,
      "/t",
      "/q",
    ]);
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("config.json readable only through a foreign group SID is still locked down (#943 follow-up)", (t) => {
  if (!HOST) return t.skip(NON_WINDOWS_REASON);
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-acl-foreign-"));
  const svcHome = path.join(base, "home");
  const svcKervan = path.join(svcHome, ".kervan");
  const svcWorkspace = path.join(svcKervan, "workspace");
  const cfgPath = path.join(svcKervan, "config.json");
  // BUILTIN\Guests is a real group but deliberately outside the four SIDs the
  // old Test-SidHasReadAccess predicate recognised (operator/Users/Everyone/
  // AuthenticatedUsers). A secret reachable only via this SID was never locked.
  const foreignSid = "S-1-5-32-546";
  try {
    fs.mkdirSync(svcWorkspace, { recursive: true });
    fs.writeFileSync(cfgPath, '{"api_key":"foreign-readable-secret"}\n');
    const body = [
      `$opSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value`,
      // Lock config to SYSTEM+Admins first, then expose it ONLY to the foreign
      // group. This makes the old predicate return false for both the operator
      // SID and the broad principals — exactly the missed case.
      `Invoke-Icacls ${psQuote(cfgPath)} @('/grant:r', '*S-1-5-18:F', '*S-1-5-32-544:F')`,
      `Invoke-Icacls ${psQuote(cfgPath)} @('/inheritance:r')`,
      `Invoke-Icacls ${psQuote(cfgPath)} @('/grant', '*${foreignSid}:RX')`,
      // The operator is usually inside Administrators, so an explicit deny is
      // needed to make the OLD predicate (operator/Users/Everyone/AuthUsers)
      // return false. Deny wins over the group grant; the rebuild below clears it.
      `Invoke-Icacls ${psQuote(cfgPath)} @('/deny', ('*' + $opSid + ':RX'))`,
      `$beforeForeign = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid '${foreignSid}'`,
      `$beforeOp = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid $opSid`,
      `$beforeUsers = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid 'S-1-5-32-545'`,
      `$report = Repair-OperatorWorkspaceAcl -ServiceHome ${psQuote(svcHome)} -ServiceKervanDir ${psQuote(svcKervan)} -WorkspaceDir ${psQuote(svcWorkspace)} -OperatorSid $opSid`,
      `$afterForeign = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid '${foreignSid}'`,
      `$afterOp = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid $opSid`,
      `$afterUsers = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid 'S-1-5-32-545'`,
      `$afterSystem = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid 'S-1-5-18'`,
      `$afterAdmins = Test-SidHasReadAccess -Path ${psQuote(cfgPath)} -Sid 'S-1-5-32-544'`,
      `Write-Output ("BEFOREF={0};BEFOREO={1};BEFOREU={2};AFTERF={3};AFTERO={4};AFTERU={5};AFTERS={6};AFTERA={7};OPREAD={8};REPAIRED={9}" -f $beforeForeign, $beforeOp, $beforeUsers, $afterForeign, $afterOp, $afterUsers, $afterSystem, $afterAdmins, $report.OperatorReadable, $report.RepairedPaths.Count)`,
    ].join("\n");
    const res = runScript(body);
    assert.equal(res.status, 0, res.stderr + res.stdout);
    const out = res.stdout.toLowerCase();
    // Preconditions: the secret is reachable through the foreign SID and through
    // nobody the old predicate checked — so the old code would skip the repair.
    assert.match(out, /beforef=true/);
    assert.match(out, /beforeo=false/);
    assert.match(out, /beforeu=false/);
    // Postconditions: only SYSTEM+Admins remain, and the operator keeps the
    // traverse/read the installer grants on home/.kervan/workspace.
    assert.match(out, /afterf=false/);
    assert.match(out, /aftero=false/);
    assert.match(out, /afteru=false/);
    assert.match(out, /afters=true/);
    assert.match(out, /aftera=true/);
    assert.match(out, /opread=true/);
    assert.match(out, /repaired=[1-9]/);
  } finally {
    // The config DACL is now SYSTEM/Admins-only; restore owner access before
    // removing the tree so DeleteFileW succeeds on the locked leaf.
    spawnSync("icacls.exe", [
      base,
      "/grant",
      `${process.env.USERNAME}:(OI)(CI)F`,
      "/t",
      "/q",
    ]);
    spawnSync("icacls.exe", [
      base,
      "/grant",
      `${process.env.USERNAME}:F`,
      "/t",
      "/q",
    ]);
    fs.rmSync(base, { recursive: true, force: true });
  }
});
