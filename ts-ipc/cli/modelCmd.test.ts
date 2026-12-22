import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { modelHelp, parseModelCliArgs } from "./modelCmd.js";

describe("parseModelCliArgs (#925)", () => {
  it("parses list, --json, set <session> <model>, help, and invalid args", () => {
    assert.deepEqual(parseModelCliArgs([]), { kind: "help" });
    assert.deepEqual(parseModelCliArgs(["--help"]), { kind: "help" });
    assert.deepEqual(parseModelCliArgs(["list"]), {
      kind: "list",
      json: false,
    });
    assert.deepEqual(parseModelCliArgs(["list", "--json"]), {
      kind: "list",
      json: true,
    });
    assert.deepEqual(parseModelCliArgs(["set", "home", "hy4-flash"]), {
      kind: "set",
      sessionId: "home",
      model: "hy4-flash",
    });
    assert.equal(parseModelCliArgs(["set", "home"]).kind, "error");
    assert.equal(
      parseModelCliArgs(["set", "home", "hy4-flash", "extra"]).kind,
      "error",
    );
    assert.equal(parseModelCliArgs(["set", "   ", "   "]).kind, "error");
    assert.equal(
      parseModelCliArgs(["set", "home", "--bogus", "m"]).kind,
      "error",
    );
    assert.equal(parseModelCliArgs(["list", "--bogus"]).kind, "error");
    assert.equal(parseModelCliArgs(["unknown"]).kind, "error");
    assert.match(modelHelp, /kervan model set <session_id> <model>/);
  });
});
