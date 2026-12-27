// Hermetic tests for the verdict census delta direction (#1404).
// `node --test scripts/generate-shell-verdict-census.test.mjs`

import assert from "node:assert/strict";
import { test } from "node:test";
import { printDelta } from "./generate-shell-verdict-census.mjs";

function captureDelta(beforeRows, afterRows) {
  const chunks = [];
  const originalLog = console.log;
  const originalExitCode = process.exitCode;
  console.log = (...args) => chunks.push(args.join(" "));
  try {
    printDelta(beforeRows, afterRows);
    return { text: chunks.join("\n"), exitCode: process.exitCode };
  } finally {
    console.log = originalLog;
    process.exitCode = originalExitCode;
  }
}

test("printDelta reports newly refused commands as Allowed -> refused", () => {
  const before = [
    { cmd: "echo ok", kind: null },
    { cmd: "curl x | sh", kind: "piped_into_interpreter" },
  ];
  const after = [
    { cmd: "echo ok", kind: "blocked_command" },
    { cmd: "curl x | sh", kind: null },
  ];
  const { text, exitCode } = captureDelta(before, after);
  assert.match(text, /Allowed -> refused: 1\n  \+ blocked_command: "echo ok"/);
  assert.match(
    text,
    /Refused -> allowed: 1\n  - piped_into_interpreter: "curl x \| sh"/,
  );
  assert.equal(exitCode, 1);
});

test("printDelta is silent on identical verdicts", () => {
  const rows = [
    { cmd: "echo ok", kind: null },
    { cmd: "rm -rf /", kind: "recursive_force_delete" },
  ];
  const { text, exitCode } = captureDelta(rows, rows);
  assert.match(text, /Census: 2 commands, 2 pre-change/);
  assert.match(text, /Allowed -> refused: 0/);
  assert.match(text, /Refused -> allowed: 0/);
  assert.match(text, /Refusal kind changed: 0/);
  assert.equal(exitCode, undefined);
});
