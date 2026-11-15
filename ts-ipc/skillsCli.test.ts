/**
 * `kervan skills` CLI passthrough (#386).
 *
 * The dispatch contract is narrow and worth pinning: argv reaches the Rust
 * subcommand **verbatim** (so `--json`/`--cwd`/`--source` are never
 * re-interpreted by the TypeScript half), and the child's exit code becomes
 * ours (so a failed `skills install` stays a failure). A regression here is
 * silent — `kervan skills status` would quietly go back to being an LLM
 * prompt — so these tests drive the real function through an injected spawn.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert";

import { runSkillsCommand, skillsArgv } from "./skillsCli.js";

/** Colors are on whenever the runner is not a TTY-detected one. */
const ANSI = /\u001b\[[0-9;]*m/g;
const plain = (text: string): string => text.replace(ANSI, "");

interface SpawnCall {
  command: string;
  args: readonly string[];
  options: { stdio: "inherit" };
}

/** A spawn seam that records the call and reports `status`. */
function recordingSpawn(status: number | null) {
  const calls: SpawnCall[] = [];
  const spawn = (
    command: string,
    args: readonly string[],
    options: { stdio: "inherit" },
  ) => {
    calls.push({ command, args, options });
    return { status };
  };
  return { calls, spawn };
}

/** Run `fn` while capturing what it writes to stderr. */
function captureStderr(fn: () => number): { code: number; stderr: string } {
  const original = console.error;
  const lines: string[] = [];
  console.error = (...args: unknown[]) => {
    lines.push(args.map(String).join(" "));
  };
  try {
    const code = fn();
    return { code, stderr: plain(lines.join("\n")) };
  } finally {
    console.error = original;
  }
}

describe("kervan skills passthrough (#386)", () => {
  it("forwards `status` argv verbatim to the core `skills` subcommand", () => {
    const { calls, spawn } = recordingSpawn(0);
    const code = runSkillsCommand(
      ["status", "--cwd", "/tmp/ws with spaces"],
      "/opt/kervan/kervan-core",
      spawn,
    );

    assert.equal(code, 0);
    assert.equal(calls.length, 1);
    assert.equal(calls[0].command, "/opt/kervan/kervan-core");
    assert.deepEqual(calls[0].args, [
      "skills",
      "status",
      "--cwd",
      "/tmp/ws with spaces",
    ]);
    // Inherited stdio is what keeps the scan on stdout and the frontmatter
    // warnings on stderr — the property issue #386 section 0 depends on.
    assert.deepEqual(calls[0].options, { stdio: "inherit" });
  });

  it("passes `--json` through untouched (no TS-side parsing)", () => {
    const { calls, spawn } = recordingSpawn(0);
    runSkillsCommand(["status", "--json"], "/bin/kervan-core", spawn);

    assert.deepEqual(calls[0].args, ["skills", "status", "--json"]);
  });

  it("forwards `install --bundled --source <dir> [--force] [--json]`", () => {
    const { calls, spawn } = recordingSpawn(0);
    const code = runSkillsCommand(
      ["install", "--bundled", "--source", "/repo/.kervan/skills", "--force"],
      "/bin/kervan-core",
      spawn,
    );

    assert.equal(code, 0);
    assert.deepEqual(calls[0].args, [
      "skills",
      "install",
      "--bundled",
      "--source",
      "/repo/.kervan/skills",
      "--force",
    ]);
  });

  it("forwards an empty argv as a bare `skills` call", () => {
    assert.deepEqual(skillsArgv([]), ["skills"]);

    const { calls, spawn } = recordingSpawn(0);
    assert.equal(runSkillsCommand([], "/bin/kervan-core", spawn), 0);
    assert.deepEqual(calls[0].args, ["skills"]);
  });

  it("propagates the child's non-zero exit code", () => {
    for (const status of [1, 2, 64, 128]) {
      const { spawn } = recordingSpawn(status);
      assert.equal(
        runSkillsCommand(["install", "--bundled"], "/bin/kervan-core", spawn),
        status,
        `exit code ${status} must not be flattened`,
      );
    }
  });

  it("fails with exit 1 (and a build hint) when the binary cannot be run", () => {
    const spawn = () => ({ status: null, error: new Error("ENOENT: not found") });
    const { code, stderr } = captureStderr(() =>
      runSkillsCommand(["status"], "/missing/kervan-core", spawn),
    );

    assert.equal(code, 1);
    assert.match(stderr, /Could not run the kervan-core binary/);
    assert.match(stderr, /cargo build --release/);
  });

  it("treats a death without an exit status as a failure, never as success", () => {
    const spawn = () => ({ status: null });
    const { code, stderr } = captureStderr(() =>
      runSkillsCommand(["status"], "/bin/kervan-core", spawn),
    );

    assert.equal(code, 1);
    assert.match(stderr, /ended without an exit status/);
  });

  it("the passthrough never spawns a daemon or a REPL", () => {
    // Guard against the original bug: the argv must be the `skills`
    // subcommand, never a chat prompt payload.
    const { calls, spawn } = recordingSpawn(0);
    runSkillsCommand(["status"], "/bin/kervan-core", spawn);
    assert.equal(calls[0].args[0], "skills");
    assert.ok(
      !calls[0].args.includes("submitMessage"),
      "skills must not use the chat RPC path",
    );
  });
});
