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
});
