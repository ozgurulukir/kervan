/**
 * `kervan completion <shell>` (#392).
 *
 * `completion <shell>` was half-advertised: listed in
 * `cli/globalCommands.ts`, absent from `kervan --help`, and dispatched
 * nowhere — so `kervan completion bash` fell through to the #370 safety net
 * and exited 2. It is now implemented, and these tests pin the properties that
 * make it worth having rather than a fourth surface to drift:
 *
 * * the scripts are real (non-empty, name the `kervan` entry point, and use
 *   the shell's own registration command),
 * * the word list is **derived** from `ONE_SHOT_COMMANDS`, so a subcommand
 *   added to the help table cannot be missing from completion,
 * * every failure is loud: an unknown or missing shell exits 2 with usage on
 *   stderr and *nothing* on stdout, so `eval "$(kervan completion $SHELL)"`
 *   cannot silently succeed,
 * * `--help` prints its own usage, never the top-level help (#390).
 *
 * The command is pure text — no session, no daemon — so it is tested by
 * calling it with recording sinks. Nothing here spawns a shell.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert";
import { spawnSync } from "node:child_process";

import {
  COMPLETION_SHELLS,
  completionScript,
  completionWords,
  runCompletionCommand,
} from "./cli/completion.js";
import { ONE_SHOT_COMMANDS } from "./cli/oneShotCommands.js";

/** Colors are on whenever the runner is not a TTY-detected one. */
const ANSI = /\u001b\[[0-9;]*m/g;
const plain = (text: string): string => text.replace(ANSI, "");

/** `kervan --help`'s own markers — `completion --help` must not contain them. */
const TOP_LEVEL_MARKERS = [/EXAMPLES:/, /Kervan v\d/, /-p, --prompt <text>/];

/** How each shell registers a completion function, in its own dialect. */
const REGISTRATION: Record<(typeof COMPLETION_SHELLS)[number], RegExp> = {
  bash: /^complete (-F|-[A-Za-z]+) .*kervan$/m,
  zsh: /^#compdef kervan$/m,
  fish: /^complete -c kervan /m,
};

describe("generated completion scripts (#392)", () => {
  for (const shell of COMPLETION_SHELLS) {
    it(`emits a non-empty ${shell} script that names the kervan entry point`, () => {
      const script = completionScript(shell);
      assert.ok(script, `${shell} must have a script`);
      assert.ok(script.trim().length > 0, `${shell} script is empty`);
      // The CLI entry point must appear: the script is registered for `kervan`.
      assert.match(script, /\bkervan\b/, `${shell} script must name kervan`);
      // ... and in the shell's own registration dialect, not in prose.
      assert.match(script, REGISTRATION[shell], `registration line for ${shell}`);
      // It is a completion script, so it must not print anything when sourced.
      assert.doesNotMatch(script, /^\s*(echo|printf)\s/m);
      assert.ok(script.endsWith("\n"), `${shell} script must end with a newline`);
    });
  }

  it("offers every ONE_SHOT_COMMANDS name and alias in every shell (#392)", () => {
    // Derived, not hand-written: the completion word list is
    // `ONE_SHOT_COMMANDS` names + aliases, so a command added to the help
    // table shows up here without anyone editing three templates.
    const expected = ONE_SHOT_COMMANDS.flatMap((command) => [
      command.name,
      ...(command.aliases ?? []),
    ]);
    assert.deepEqual(completionWords(), expected, "the word list must be derived");

    for (const shell of COMPLETION_SHELLS) {
      const script = completionScript(shell) ?? "";
      for (const word of expected) {
        assert.ok(
          script.includes(word),
          `the ${shell} script must complete '${word}'`,
        );
      }
    }
  });

  it("adds no word that the CLI does not dispatch (#392)", () => {
    // The other direction: completion must not invent a command. Every word
    // is a literal `args[0] === "…"` in `cli.ts` (the parity test in
    // oneShotCommands.test.ts checks the table against the dispatch chain).
    const declared = new Set(
      ONE_SHOT_COMMANDS.flatMap((command) => [
        command.name,
        ...(command.aliases ?? []),
      ]),
    );
    for (const word of completionWords()) {
      assert.ok(declared.has(word), `'${word}' is not a dispatched command`);
    }
  });

  it("completes subcommands and does not pretend to complete flags (#392)", () => {
    // Scope is deliberate: word 1 only. A flag list here would be a fourth
    // thing to keep in sync with `main()`'s ad-hoc parsing.
    const bash = completionScript("bash") ?? "";
    assert.match(bash, /\[\s*"\$\{COMP_CWORD\}"\s+-eq\s+1\s*\]/);
    assert.match(bash, /compgen -W '/);
    const zsh = completionScript("zsh") ?? "";
    assert.match(zsh, /compadd -a subcommands/);
    const fish = completionScript("fish") ?? "";
    assert.match(fish, /-n '__fish_use_subcommand'/);
    // No flag is ever offered as a completion candidate.
    for (const shell of COMPLETION_SHELLS) {
      const script = completionScript(shell) ?? "";
      assert.doesNotMatch(
        script,
        /compgen -W '[^']*--/,
        `the ${shell} script must not complete flags`,
      );
    }
  });

  it("returns null for a shell it cannot generate a script for", () => {
    for (const shell of ["powershell", "nu", "elvish", "", "BASH"]) {
      assert.equal(completionScript(shell), null, shell);
    }
  });

  it("is syntactically valid bash (skipped when bash is unavailable)", (t) => {
    const bash = spawnSync("bash", ["-c", "exit 0"]).status === 0;
    if (!bash) {
      t.skip("bash is not installed");
      return;
    }
    const script = completionScript("bash") ?? "";
    const check = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
    assert.equal(
      check.status,
      0,
      `bash -n rejected the generated script: ${check.stderr}`,
    );
  });
});

describe("`kervan completion` exit codes (#392)", () => {
  const run = (argv: string[]) => {
    const out: string[] = [];
    const err: string[] = [];
    const code = runCompletionCommand(argv, {
      out: (text) => out.push(text),
      err: (text) => err.push(text),
    });
    return { code, out: out.join(""), err: err.join("") };
  };

  for (const shell of COMPLETION_SHELLS) {
    it(`prints the ${shell} script on stdout and exits 0`, () => {
      const result = run([shell]);
      assert.equal(result.code, 0);
      assert.equal(result.err, "", "a successful run writes nothing to stderr");
      assert.equal(result.out, completionScript(shell));
    });
  }

  it("exits 2 with usage on stderr and NOTHING on stdout for an unknown shell", () => {
    // `eval "$(kervan completion powershell)"` must fail, not eval silence.
    const result = run(["powershell"]);
    assert.equal(result.code, 2);
    assert.equal(result.out, "", "nothing may reach stdout");
    assert.match(result.err, /unknown shell 'powershell'/);
    assert.match(result.err, /USAGE: kervan completion <bash\|zsh\|fish>/);
  });

  it("exits 2 with usage when no shell is given", () => {
    const result = run([]);
    assert.equal(result.code, 2);
    assert.match(result.err, /USAGE: kervan completion <bash\|zsh\|fish>/);
    assert.match(result.err, /bash/);
    assert.match(result.err, /zsh/);
    assert.match(result.err, /fish/);
  });

  it("prints its OWN help for `--help`, never the top-level help (#390)", () => {
    for (const flag of ["--help", "-h"]) {
      const result = run([flag]);
      assert.equal(result.code, 0, `${flag} is a help request, not a failure`);
      assert.equal(result.out.length > 0, true);
      const rendered = plain(result.out);
      assert.match(rendered, /kervan completion\b/, "it must name itself");
      assert.match(rendered, /USAGE: kervan completion <bash\|zsh\|fish>/);
      for (const marker of TOP_LEVEL_MARKERS) {
        assert.doesNotMatch(
          rendered,
          marker,
          `'completion ${flag}' leaked the top-level help`,
        );
      }
    }
  });

  it("treats `completion bash --help` as a help request, not a script dump", () => {
    // Mirrors `wantsHelp`, which scans every position: `cli.ts` answers this
    // before the dispatch, and the runner agrees if called directly.
    const result = run(["bash", "--help"]);
    assert.equal(result.code, 0);
    assert.match(plain(result.out), /USAGE: kervan completion/);
  });
});
