import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

describe("server startup logging security", () => {
  test("server.ts does not log plain text Auth Token", () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const code = fs.readFileSync(serverPath, "utf-8");

    // Ensure raw Auth Token line is not logged
    assert.equal(
      code.includes("Auth Token:"),
      false,
      "server.ts must not output plain text Auth Token to stdout logs",
    );
  });

  test("rpc passthrough is allowlist-gated and static responses carry security headers", () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const code = fs.readFileSync(serverPath, "utf-8");

    // The rpc case must consult the allowlist before forwarding anything to
    // the daemon — a refactor that drops the gate re-opens a mutation
    // pass-through (config/trust/permission surface) to any page payload.
    assert.match(code, /isRpcMethodAllowed\(msg\.method\)/);
    // Static responses must carry the security header set.
    assert.match(code, /securityResponseHeaders\(\)/);
  });
});
