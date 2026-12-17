// Windows packager staging guard — `node --test scripts/package-windows-staging.test.mjs`
//
// Static assertions run everywhere: the packager must stage under a random
// GUID directory, refuse reparse points before recursive deletion, and clean
// up in `finally`. A real PowerShell parse runs only where a host exists.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const SCRIPT = path.join(ROOT, "scripts/package-windows.ps1");
const TEXT = fs.readFileSync(SCRIPT, "utf8");

test("staging is unguessable, owner-created, and always cleaned up", () => {
  assert.match(TEXT, /\[guid\]::NewGuid\(\)\.ToString\('N'\)/);
  assert.doesNotMatch(TEXT, /Join-Path \$env:TEMP "kervan-pkg-\$ver"/);
  assert.match(
    TEXT,
    /try \{[\s\S]*?\} finally \{[\s\S]*?Remove-Staging -Path \$staging/,
  );
  assert.match(
    TEXT,
    /New-Item -ItemType Directory -Path \$staging -ErrorAction Stop/,
  );
});

test("recursive delete refuses reparse points at and under staging", () => {
  assert.match(TEXT, /function Remove-Staging/);
  assert.match(TEXT, /Attributes\]::ReparsePoint/);
  assert.match(TEXT, /-Attributes ReparsePoint/);
  assert.doesNotMatch(TEXT, /Remove-Item \$staging -Recurse -Force/);
});

const host = ["pwsh", "powershell.exe"].find((name) => {
  const probe = spawnSync(name, [
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    "exit 0",
  ]);
  return !probe.error && probe.status === 0;
});

test(
  "the packager parses in PowerShell",
  { skip: host ? false : "no PowerShell host (pwsh/powershell.exe) on PATH" },
  () => {
    const code = `
      $tokens = $null; $errors = $null
      [System.Management.Automation.Language.Parser]::ParseFile(
        '${SCRIPT.replaceAll("'", "''")}', [ref]$tokens, [ref]$errors) | Out-Null
      if ($errors.Count) { $errors | ForEach-Object { Write-Error $_.Message }; exit 1 }
    `;
    const result = spawnSync(
      host,
      ["-NoProfile", "-NonInteractive", "-Command", code],
      {
        encoding: "utf8",
      },
    );
    assert.equal(result.status, 0, result.stderr);
  },
);
