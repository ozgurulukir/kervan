/**
 * One-shot subcommand help routing (#390).
 *
 * Two regressions are pinned here, both of which were invisible before because
 * nothing imported this surface:
 *
 * 1. `kervan --help` carried a hand-maintained `COMMANDS:` list, so it could
 *    (and did) advertise a subcommand that had no dispatch — `completion
 *    <shell>`, which PR #391 hid instead of wiring up — and miss the ones that
 *    were added later. The list now comes from `ONE_SHOT_COMMANDS`, and these
 *    tests compare it against the dispatch chain in `cli.ts` and against
 *    `docs/usage/`. #392 finished the job the other way round: `completion`
 *    is implemented and is asserted to be advertised, not hidden.
 * 2. The generic `-h/--help` catch-all ran before the subcommand dispatches, so
 *    `kervan skills --help` printed the top-level help. The fix is an ORDERING
 *    fix, so it is pinned by asserting on the order in `cli.ts` (the CLI calls
 *    `main()` at import time and cannot be imported by a test) plus the pure
 *    routing predicate the CLI consults.
 *
 * Colours are on whenever the runner is not a TTY-detected one, so every
 * assertion goes through `plain()`.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert";
import * as fs from "node:fs";
import { fileURLToPath } from "node:url";

import {
  ONE_SHOT_COMMANDS,
  evolutionHelp,
  oneShotHelpText,
  renderOneShotCommands,
  wantsHelp,
} from "./cli/oneShotCommands.js";
import { COMPLETION_SHELLS } from "./cli/completion.js";
import { isPureHelpRequest, runSkillsCommand } from "./skillsCli.js";

/** Colors are on whenever the runner is not a TTY-detected one. */
const ANSI = /\u001b\[[0-9;]*m/g;
const plain = (text: string): string => text.replace(ANSI, "");

/** `kervan --help`'s own markers — a per-command help must not contain them. */
const TOP_LEVEL_MARKERS = [/EXAMPLES:/, /Kervan v\d/, /-p, --prompt <text>/];

const cliSource = (): string =>
  fs.readFileSync(fileURLToPath(new URL("./cli.ts", import.meta.url)), "utf8");

const usageDoc = (): string => {
  const usageDir = fileURLToPath(new URL("../docs/usage/", import.meta.url));
  return fs
    .readdirSync(usageDir)
    .filter((name) => name.endsWith(".md"))
    .map((name) => fs.readFileSync(`${usageDir}${name}`, "utf8"))
    .join("\n");
};

describe("`kervan --help` command list (#390)", () => {
  it("renders one row per one-shot command, in table order", () => {
    const lines = renderOneShotCommands();
    assert.equal(lines.length, ONE_SHOT_COMMANDS.length);
    for (const [index, command] of ONE_SHOT_COMMANDS.entries()) {
      assert.ok(
        plain(lines[index]).includes(command.usage),
        `row ${index} must carry the usage '${command.usage}': ${lines[index]}`,
      );
      assert.ok(
        plain(lines[index]).includes(command.summary),
        `row ${index} must carry the summary: ${lines[index]}`,
      );
    }
  });

  it("keeps the pre-#390 column layout byte-for-byte", () => {
    const lines = plain(renderOneShotCommands().join("\n"));
    // Unchanged rows: a regression here means the help got reflowed.
    assert.ok(
      lines.includes(
        "  skills [command]    Skills scan/install: status [--json] | install --bundled --source <dir>",
      ),
      lines,
    );
    assert.ok(
      lines.includes(
        "  evolution [command] Trajectory attribution: stats [--json] | export --out <path>",
      ),
      lines,
    );
    // A usage wider than the 20-column gutter keeps a two-space gap.
    assert.ok(
      lines.includes(
        "  trust add|list|revoke  Manage workspace trust (add --scope full|read-only)",
      ),
      lines,
    );
  });

  it("advertises `completion`, which is dispatched and works (#392)", () => {
    // The mirror of the pre-#392 assertion: `completion <shell>` used to be
    // listed in `globalCommands.ts` with no dispatch, so `kervan completion
    // bash` hit the #370 safety net and exited 2, and help was edited to hide
    // it. It is now implemented (`cli/completion.ts`), dispatched before the
    // generic help fallback, documented in docs/usage/ and pinned here.
    const names = ONE_SHOT_COMMANDS.map((command) => command.name);
    assert.ok(names.includes("completion"));
    const rows = plain(renderOneShotCommands().join("\n"));
    assert.ok(rows.includes("  completion <bash|zsh|fish>"));

    // The shells the row promises are the shells `completionScript` generates.
    const entry = ONE_SHOT_COMMANDS.find((command) => command.name === "completion");
    assert.ok(entry, "the table must carry a completion entry");
    for (const shell of COMPLETION_SHELLS) {
      assert.ok(
        entry.usage.includes(shell),
        `the usage '${entry.usage}' must name the '${shell}' shell`,
      );
    }
  });
});

describe("one-shot help routing (#390)", () => {
  it("recognises `-h`/`--help` in any position", () => {
    assert.ok(wantsHelp(["--help"]));
    assert.ok(wantsHelp(["-h"]));
    assert.ok(wantsHelp(["skills", "--help"]));
    assert.ok(!wantsHelp([]));
    assert.ok(!wantsHelp(["status"]));
    assert.ok(!wantsHelp(["--json"]));
  });

  it("answers help only for commands whose usage text lives in the CLI", () => {
    const owners = [
      "config",
      "doctor",
      "diag",
      "health",
      "sessions",
      "model",
      "status",
      "evolution",
      "telemetry",
      "completion",
    ];
    for (const name of owners) {
      assert.equal(typeof oneShotHelpText(name), "string", name);
    }
    // Forwarded to the Rust binary (skills, trust) or rendered by the runner
    // that owns it (mesh, init) — never by this fallback.
    for (const name of ["skills", "trust", "mesh", "init", undefined]) {
      assert.equal(oneShotHelpText(name), null, String(name));
    }
  });

  it("prints THAT subcommand's usage, never the top-level help", () => {
    for (const command of [
      "config",
      "doctor",
      "diag",
      "health",
      "sessions",
      "model",
      "status",
      "evolution",
      "telemetry",
      "completion",
    ]) {
      const text = oneShotHelpText(command);
      assert.ok(text, `${command} must have its own help`);
      const rendered = plain(text);
      // `evolution`'s text is shared with the `/evolution` slash command, so
      // it names itself in the slash spelling — either one is "its own help".
      assert.match(
        rendered,
        new RegExp(`(kervan |/)${command}\\b`),
        `${command} help must name itself: ${rendered}`,
      );
      for (const marker of TOP_LEVEL_MARKERS) {
        assert.doesNotMatch(
          rendered,
          marker,
          `${command} help leaked the top-level help`,
        );
      }
    }
  });

  it("`evolution --help` is the same text the /evolution command prints", () => {
    assert.equal(oneShotHelpText("evolution"), evolutionHelp);
    assert.match(plain(evolutionHelp), /stats \[--json\]/);
  });

  it("runs the one-shot help BEFORE the generic fallback, and the fallback after the chain", () => {
    const source = cliSource();
    const ownHelp = source.indexOf("const ownHelp = oneShotHelpText(args[0])");
    const configDispatch = source.indexOf('if (args[0] === "config")');
    const skillsDispatch = source.indexOf('if (args[0] === "skills")');
    const fallback = source.indexOf("const ownHelp") >= 0
      ? source.indexOf(
          "// #390: the generic top-level help is the FALLBACK",
          ownHelp,
        )
      : -1;

    assert.ok(ownHelp > 0, "the CLI must consult oneShotHelpText");
    assert.ok(fallback > 0, "the generic help fallback must still exist");
    assert.ok(
      ownHelp < configDispatch,
      "the one-shot help must be asked before the chain swallows it",
    );
    assert.ok(
      fallback > skillsDispatch,
      "the generic help must be the fallback, after the skills dispatch (#390)",
    );

    // #392: `completion` dispatches before the generic help, so `kervan
    // completion --help` answers with its own usage and `kervan completion
    // powershell` exits 2 instead of being read as a prompt.
    const completionDispatch = source.indexOf('if (args[0] === "completion")');
    assert.ok(completionDispatch > 0, "the CLI must dispatch `completion`");
    assert.ok(
      completionDispatch < fallback,
      "the completion dispatch must precede the generic help fallback (#392)",
    );
    assert.ok(
      completionDispatch > skillsDispatch,
      "the completion dispatch belongs next to health/evolution/skills",
    );
    // `kervan --version` stays exactly where it was: before the chain.
    const version = source.indexOf('args.includes("-v")');
    assert.ok(version > 0 && version < configDispatch);
  });
});

describe("one-shot command list parity (#390)", () => {
  it("matches the dispatch chain in cli.ts exactly", () => {
    const source = cliSource();
    // Scope the scan to main()'s dispatch chain: every one-shot command must be
    // handled there, BEFORE the session path (the `#370 safety net` marker), or
    // it would open a session and trip the workspace gate.
    const chainStart = source.indexOf("async function main()");
    const chainEnd = source.indexOf("// #370 safety net");
    assert.ok(chainStart > 0 && chainEnd > chainStart, "dispatch chain found");
    const chain = source.slice(chainStart, chainEnd);
    const dispatched = new Set<string>();
    for (const match of chain.matchAll(/args\[0\] === "([a-z/-]+)"/g)) {
      dispatched.add(match[1]);
    }
    // The table's names plus their aliases must cover every dispatched literal.
    const declared = new Set<string>();
    for (const command of ONE_SHOT_COMMANDS) {
      declared.add(command.name);
      for (const alias of command.aliases ?? []) declared.add(alias);
    }
    const undocumented = [...dispatched].filter((name) => !declared.has(name));
    const undeclared = [...declared].filter((name) => !dispatched.has(name));
    assert.deepEqual(undocumented, [], "dispatched but not in the help table");
    assert.deepEqual(undeclared, [], "in the help table but not dispatched");
  });

  it("is documented in docs/usage/", () => {
    const doc = usageDoc();
    for (const command of ONE_SHOT_COMMANDS) {
      assert.match(
        doc,
        new RegExp(`kervan ${command.name}\\b`),
        `docs/usage/ must document 'kervan ${command.name}'`,
      );
    }
  });
});

describe("kervan skills --help exit code (#390)", () => {
  const recordingSpawn = (status: number) => {
    const calls: Array<{ command: string; args: readonly string[] }> = [];
    return {
      calls,
      spawn: (command: string, args: readonly string[]) => {
        calls.push({ command, args });
        return { status };
      },
    };
  };

  it("normalises a usage-error exit to 0 for a pure help request", () => {
    assert.ok(isPureHelpRequest(["--help"]));
    assert.ok(isPureHelpRequest(["-h"]));
    assert.ok(!isPureHelpRequest([]));
    assert.ok(!isPureHelpRequest(["status"]));
    // The child still printed the Rust usage; only its code is normalised, and
    // only for a pure help request.
    assert.ok(!isPureHelpRequest(["status", "--help"]));
  });

  it("forwards `--help` to the Rust subcommand and exits 0", () => {
    const { calls, spawn } = recordingSpawn(2);
    const code = runSkillsCommand(["--help"], "/bin/kervan-core", spawn);

    assert.equal(code, 0, "a help request is not a failure");
    assert.deepEqual(calls[0].args, ["skills", "--help"]);
  });

  it("still fails when the help flag rides along with real work", () => {
    for (const args of [["status", "--help"], ["install", "--bundled"]]) {
      const { spawn } = recordingSpawn(2);
      assert.equal(
        runSkillsCommand(args, "/bin/kervan-core", spawn),
        2,
        `'skills ${args.join(" ")}' must keep its exit code`,
      );
    }
  });
});
