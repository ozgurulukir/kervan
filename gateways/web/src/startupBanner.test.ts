import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { startupLogLines } from "./startupBanner.js";

const TOKEN = "banner-token-0123456789abcdef";

function banner(host: string) {
  return startupLogLines(host, 8080, TOKEN, "/work", 42, "/public").join("\n");
}

describe("web gateway startup banner (#1199)", () => {
  test("never prints the token, whichever source supplied it", () => {
    const output = banner("0.0.0.0");
    assert.equal(output.includes(TOKEN), false);
    assert.match(output, /http:\/\/localhost:8080\/\?token=\[REDACTED\]/);
    assert.match(output, /Address: localhost:8080/);
  });

  test("a loopback bind has no plaintext LAN warning", () => {
    for (const host of ["127.0.0.1", "localhost", "::1"]) {
      assert.doesNotMatch(banner(host), /WARNING: plaintext HTTP/);
    }
  });

  test("a non-loopback bind warns that HTTP is unencrypted", () => {
    for (const host of ["0.0.0.0", "192.168.1.5"]) {
      const output = banner(host);
      assert.match(output, /WARNING: plaintext HTTP on a non-loopback bind/);
      assert.match(output, /token and session cookie travel unencrypted/);
      assert.match(output, /terminate TLS in front of this gateway/);
      assert.equal(output.includes(TOKEN), false);
    }
  });

  test("server.ts re-exports the banner seam", async () => {
    const { startupLogLines: fromServer } = await import("./server.js");
    assert.equal(fromServer, startupLogLines);
  });
});
