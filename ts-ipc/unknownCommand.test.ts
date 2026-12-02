import { describe, it } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { fileURLToPath } from "node:url";
import { checkUnknownCommand } from "./cli/unknownCommand.js";

describe("unknown bare subcommand rejection (#815)", () => {
  it("rejects unknown bare verbs with exit 2 and a -p/--prompt hint", () => {
    for (const argv of [
      ["metrics"],
      ["diag"],
      ["stats"],
      ["monitor"],
      ["watch"],
      ["telemetri", "stats"],
      ["stats", "--json"],
      ["--json", "stats"],
    ]) {
      const res = checkUnknownCommand(argv);
      assert.ok(res, `expected rejection for ${JSON.stringify(argv)}`);
      assert.equal(res.exitCode, 2);
      assert.match(res.message, /unknown command:/);
      assert.match(res.message, /-p\/--prompt/);
    }
  });

  it("suggests nearest known command for typos", () => {
    const res = checkUnknownCommand(["stats"]);
    assert.ok(res);
    assert.match(res.message, /did you mean .*'status'/);

    const docTypo = checkUnknownCommand(["doctr"]);
    assert.ok(docTypo);
    assert.match(docTypo.message, /did you mean .*'doctor'/);
  });

  it("treats unknown monitoring verbs uniformly through the same check", () => {
    const mon = checkUnknownCommand(["monitor"]);
    const watch = checkUnknownCommand(["watch"]);
    assert.ok(mon && watch);
    assert.equal(mon.exitCode, watch.exitCode);
    assert.match(mon.message, /^unknown command: 'monitor'/);
    assert.match(watch.message, /^unknown command: 'watch'/);
  });

  it("allows explicit -p/--prompt, multi-word positional prompts, and REPL", () => {
    for (const argv of [
      [],
      ["--json"],
      ["-p", "telemetry"],
      ["--prompt", "diag"],
      ["--prompt=telemetry"],
      ["Explain this project"],
      ["fix the tests"],
    ]) {
      assert.equal(
        checkUnknownCommand(argv),
        null,
        `expected allow for ${JSON.stringify(argv)}`,
      );
    }
  });

  it("still rejects unknown slash commands with exit 1", () => {
    for (const argv of [["/telemetry"], ["--json", "/telemetry"]]) {
      const res = checkUnknownCommand(argv);
      assert.ok(res);
      assert.equal(res.exitCode, 1);
      assert.match(res.message, /Slash commands are interactive/);
    }

    const ansiSlash = checkUnknownCommand(["/\u001b]52;c;ZmlsZQ==\u0007evil"]);
    assert.ok(ansiSlash);
    assert.equal(ansiSlash.exitCode, 1);
    assert.ok(!ansiSlash.message.includes("\u001b]52"));
  });

  it("rejects unquoted multi-word positional tokens starting with an unknown verb", () => {
    const res = checkUnknownCommand(["fix", "the", "tests"]);
    assert.ok(res);
    assert.equal(res.exitCode, 2);
    assert.match(res.message, /unknown command: 'fix'/);
  });

  it("guides misplaced known subcommands and empty -p/--prompt= fallbacks", () => {
    const misplaced = checkUnknownCommand(["--json", "status"]);
    assert.ok(misplaced);
    assert.equal(misplaced.exitCode, 2);
    assert.match(misplaced.message, /unknown command placement for 'status'/);

    for (const argv of [
      ["-p", "", "metrics"],
      ["--prompt=", "metrics"],
    ]) {
      const res = checkUnknownCommand(argv);
      assert.ok(res);
      assert.equal(res.exitCode, 2);
      assert.match(res.message, /unknown command: 'metrics'/);
    }
  });

  it("runs checkUnknownCommand in cli.ts before daemon discovery or IPC", () => {
    const cli = fs.readFileSync(
      fileURLToPath(new URL("./cli.ts", import.meta.url)),
      "utf8",
    );
    const checkIdx = cli.indexOf("checkUnknownCommand(args)");
    const discoverIdx = cli.indexOf("discoverDaemons()");
    const connectIdx = cli.indexOf("client.connect(");
    assert.ok(checkIdx > 0, "cli.ts must call checkUnknownCommand(args)");
    assert.ok(
      checkIdx < discoverIdx && checkIdx < connectIdx,
      "unknown command rejection must precede daemon discovery and IPC",
    );
  });
});
