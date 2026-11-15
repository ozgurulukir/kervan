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
 *   added to the help table cannot be missing from completion. The candidates
 *   are parsed out of each script (`compgen -W '<…>'`, the zsh
 *   `subcommands=( … )` array, fish's `-a '<word>'` captures) and compared as
 *   *sets* in both directions — missing and extra — per shell: substring
 *   matching would be satisfied by the words in the comment header,
 * * the bash registration carries `-o bashdefault -o default`, so words past
 *   the first still get the shell's filename completion (`kervan trust add
 *   <TAB>`), instead of bash offering nothing at all,
 * * every failure is loud: an unknown or missing shell exits 2 with usage on
 *   stderr and *nothing* on stdout, so `eval "$(kervan completion $SHELL)"`
 *   cannot silently succeed,
 * * `--help` prints its own usage, never the top-level help (#390).
 *
 * The command is pure text — no session, no daemon — so almost everything here
 * calls it with recording sinks and never leaves the process. Two tests do spawn
 * a real `bash`, conditionally, and are skipped (not failed) when it is absent:
 * one runs `bash -n` over the generated bash script, the other loads it and asks
 * `complete -p kervan` what the shell recorded for the registration.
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

/** Reverse of `shellQuote` in `cli/completion.ts` — the scripts are quoted text. */
const unquote = (text: string): string => text.replace(/\\(['\\])/g, "$1");

/**
 * The candidate words a script **actually offers**, read out of the script
 * itself, one entry per shell dialect.
 *
 * These parse the emitted text rather than trusting the generator, because the
 * property under test is exactly "what a shell would offer an operator" and a
 * substring search cannot answer it: every word also occurs in the comment
 * header, so `script.includes('completion')` stays true even when the word is
 * gone from the candidate list. Each parser asserts on the shape it expects, so
 * a changed template fails loudly here instead of silently parsing to `[]` and
 * making the "nothing extra" direction vacuously pass.
 *
 * * bash — the single `compgen -W '<words>'` word list inside `_kervan_complete`.
 * * zsh  — the `subcommands=( … )` array, one quoted word per line, quotes stripped.
 * * fish — every `-a '<word>'` capture (`-d '<summary>'` is the description).
 */
const CANDIDATES: Record<(typeof COMPLETION_SHELLS)[number], (script: string) => string[]> =
  {
    bash: (script) => {
      const lists = [...script.matchAll(/compgen -W '([^']*)'/g)];
      assert.equal(
        lists.length,
        1,
        `the bash script must hold exactly one compgen -W '<words>' list, found ${lists.length}`,
      );
      return lists[0][1].split(/\s+/).filter((word) => word.length > 0);
    },
    zsh: (script) => {
      const block = /subcommands=\(\n([\s\S]*?)\n\s*\)/.exec(script);
      assert.ok(block, "the zsh script must hold a subcommands=( … ) block");
      return block[1]
        .split("\n")
        .map((line) => line.trim().replace(/,$/, ""))
        .filter((line) => line.length > 0)
        .map((line) => {
          const quoted = /^'((?:[^'\\]|\\.)*)'$/.exec(line);
          assert.ok(quoted, `unexpected zsh subcommands=( ) entry: ${line}`);
          return unquote(quoted[1]);
        });
    },
    fish: (script) => {
      const words = [...script.matchAll(/-a '((?:[^'\\]|\\.)*)'/g)].map((match) =>
        unquote(match[1]),
      );
      assert.ok(
        words.length > 0,
        "the fish script must register at least one -a '<word>' candidate",
      );
      return words;
    },
  };

/** The words `shell`'s generated script offers, as the shell would see them. */
function parsedCandidates(shell: (typeof COMPLETION_SHELLS)[number]): string[] {
  const script = completionScript(shell) ?? "";
  const words = CANDIDATES[shell](script);
  assert.ok(words.length > 0, `the ${shell} script offered no candidates at all`);
  assert.equal(
    new Set(words).size,
    words.length,
    `the ${shell} script offers a duplicate candidate: ${words.join(" ")}`,
  );
  return words;
}

/** Names + aliases, i.e. every word `kervan --help` advertises as a subcommand. */
function expectedWords(): string[] {
  return ONE_SHOT_COMMANDS.flatMap((command) => [
    command.name,
    ...(command.aliases ?? []),
  ]);
}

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
    const expected = expectedWords();
    assert.deepEqual(completionWords(), expected, "the word list must be derived");

    for (const shell of COMPLETION_SHELLS) {
      // The candidate set is PARSED out of the generated script (compgen -W,
      // subcommands=( … ), -a '…'), never substring-matched: the comment
      // header names every command too, so `includes()` would pass even with
      // the word removed from the candidate list.
      const candidates = parsedCandidates(shell);
      const missing = expected.filter((word) => !candidates.includes(word));
      assert.deepEqual(
        missing,
        [],
        `the ${shell} script does not complete: ${missing.join(", ")}`,
      );
      assert.deepEqual(
        [...candidates].sort(),
        [...expected].sort(),
        `the ${shell} candidate set must equal the ONE_SHOT_COMMANDS names + aliases`,
      );
    }
  });

  it("adds no word that the CLI does not dispatch (#392)", () => {
    // The other direction: completion must not invent a command. The words are
    // parsed from each script — completion's own set is not a second reading of
    // the same constant, which would make this assertion a tautology.
    const declared = new Set(expectedWords());
    for (const shell of COMPLETION_SHELLS) {
      const candidates = parsedCandidates(shell);
      const extra = candidates.filter((word) => !declared.has(word));
      assert.deepEqual(
        extra,
        [],
        `the ${shell} script completes words the CLI does not dispatch: ${extra.join(", ")}`,
      );
      assert.deepEqual(
        [...candidates].sort(),
        [...declared].sort(),
        `the ${shell} script must offer nothing beyond the dispatched subcommands`,
      );
    }
  });

  it("registers a fallback so words past the first keep filename completion (#392)", () => {
    // BLOCK-2 defect: `kervan trust add <TAB>` and
    // `kervan skills install --bundled --source <TAB>` take paths, but a `-F`
    // function that sets nothing has no way to *ask* for filename fallback.
    // bash only falls back when the compspec carries `-o bashdefault` /
    // `-o default`, so the registration line is the load-bearing part.
    const bash = completionScript("bash") ?? "";
    const registration = /^complete .*\bkervan$/m.exec(bash);
    assert.ok(registration, "the bash script must register a completion for kervan");
    const line = registration[0];
    assert.match(line, /-o bashdefault\b/, `bash registration needs -o bashdefault: ${line}`);
    assert.match(line, /-o default\b/, `bash registration needs -o default: ${line}`);
    // ... and the function must still decline to invent candidates at word ≥ 2,
    // because that emptiness is what the fallback fills.
    assert.match(bash, /if \[ "\$\{COMP_CWORD\}" -eq 1 \]/);
    assert.doesNotMatch(
      bash,
      /else[\s\S]*compgen -W/,
      "the bash function must not offer its own candidates past word 1",
    );
  });

  it("bash itself records the fallback options (skipped when bash is unavailable)", (t) => {
    // The previous test reads our own template text; this one round-trips the
    // registration through a real bash and asks it what it stored, so the
    // options are proven to be *accepted* by the shell and not just emitted.
    if (spawnSync("bash", ["-c", "exit 0"]).status !== 0) {
      t.skip("bash is not installed");
      return;
    }
    const script = completionScript("bash") ?? "";
    const registered = spawnSync(
      "bash",
      ["-c", 'eval "$(cat)"\ncomplete -p kervan'],
      { input: script, encoding: "utf8" },
    );
    assert.equal(registered.status, 0, `bash rejected the script: ${registered.stderr}`);
    const printed = registered.stdout.trim();
    assert.match(printed, /-o bashdefault/, `bash recorded: ${printed}`);
    assert.match(printed, /-o default/, `bash recorded: ${printed}`);
    assert.match(printed, /-F _kervan_complete/, `bash recorded: ${printed}`);
    assert.match(printed, / kervan$/, `bash recorded: ${printed}`);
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
