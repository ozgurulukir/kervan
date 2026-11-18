import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { isHostHeaderAllowed, isOriginAllowed } from "./origin.js";

describe("isOriginAllowed", () => {
  describe("allows non-browser clients", () => {
    test("missing Origin header", () => {
      assert.equal(isOriginAllowed(undefined, "127.0.0.1:8080"), true);
    });

    test("empty Origin header", () => {
      assert.equal(isOriginAllowed("", "127.0.0.1:8080"), true);
    });

    test("missing Origin even when Host is also missing", () => {
      assert.equal(isOriginAllowed(undefined, undefined), true);
    });
  });

  describe("allows same-origin upgrades", () => {
    test("exact host match", () => {
      assert.equal(
        isOriginAllowed("http://localhost:8080", "localhost:8080"),
        true,
      );
    });

    test("LAN IP host match", () => {
      assert.equal(
        isOriginAllowed("http://192.168.1.5:8080", "192.168.1.5:8080"),
        true,
      );
    });

    test("loopback equivalence: localhost vs 127.0.0.1", () => {
      assert.equal(
        isOriginAllowed("http://localhost:8080", "127.0.0.1:8080"),
        true,
      );
      assert.equal(
        isOriginAllowed("http://127.0.0.1:8080", "localhost:8080"),
        true,
      );
    });

    test("loopback equivalence: ::1", () => {
      assert.equal(isOriginAllowed("http://[::1]:8080", "[::1]:8080"), true);
      assert.equal(
        isOriginAllowed("http://localhost:8080", "[::1]:8080"),
        true,
      );
    });

    test("scheme-default ports omitted on both sides", () => {
      // Page at https://example.com upgrades wss://example.com — both Origin
      // and Host omit the default port.
      assert.equal(isOriginAllowed("https://example.com", "example.com"), true);
    });

    test("case-insensitive hostnames", () => {
      assert.equal(
        isOriginAllowed("http://LOCALHOST:8080", "localhost:8080"),
        true,
      );
    });
  });

  describe("rejects cross-origin upgrades", () => {
    test("different hostname", () => {
      assert.equal(
        isOriginAllowed("http://evil.com:8080", "127.0.0.1:8080"),
        false,
      );
    });

    test("different port", () => {
      assert.equal(
        isOriginAllowed("http://localhost:9090", "localhost:8080"),
        false,
      );
    });

    test("loopback does not equate to remote host", () => {
      assert.equal(
        isOriginAllowed("http://localhost:8080", "192.168.1.5:8080"),
        false,
      );
    });

    test("malformed Origin header", () => {
      assert.equal(isOriginAllowed("not a url", "localhost:8080"), false);
    });

    test("non-http(s) scheme", () => {
      assert.equal(
        isOriginAllowed("file:///etc/passwd", "localhost:8080"),
        false,
      );
      assert.equal(
        isOriginAllowed("javascript:alert(1)", "localhost:8080"),
        false,
      );
    });

    test("Origin present but Host missing", () => {
      assert.equal(isOriginAllowed("http://localhost:8080", undefined), false);
    });
  });

  describe("boundary: attacker-controlled hostnames that match the Host header", () => {
    test("DNS-rebinding style equal non-loopback host passes the Origin check", () => {
      // A rebound DNS name makes Origin == Host, so the ORIGIN check alone
      // cannot reject it — isHostHeaderAllowed is the check that does (and
      // the auth token remains the primary control). This test documents
      // the deliberate boundary of isOriginAllowed.
      assert.equal(
        isOriginAllowed("http://ddns.example:8080", "ddns.example:8080"),
        true,
      );
    });
  });
});

describe("isHostHeaderAllowed (loopback-bind rebinding defense, #468)", () => {
  describe("loopback bind", () => {
    test("accepts loopback Host headers", () => {
      for (const host of [
        "localhost:8080",
        "127.0.0.1:8080",
        "127.114.5.6:8080", // any 127/8 literal
        "[::1]:8080",
        "localhost", // port omitted
      ]) {
        assert.equal(isHostHeaderAllowed(host, "127.0.0.1"), true, host);
      }
    });

    test("rejects the rebinding shape: an attacker-domain Host header", () => {
      // A rebound page sends its own domain in the Host header (only the
      // IP behind it is swapped) — this is what the check exists to refuse.
      assert.equal(
        isHostHeaderAllowed("ddns.example:8080", "127.0.0.1"),
        false,
      );
      assert.equal(isHostHeaderAllowed("evil.com", "127.0.0.1"), false);
      assert.equal(isHostHeaderAllowed("192.168.1.5:8080", "localhost"), false);
    });

    test("rejects a missing Host header (fail closed)", () => {
      assert.equal(isHostHeaderAllowed(undefined, "127.0.0.1"), false);
      assert.equal(isHostHeaderAllowed("", "127.0.0.1"), false);
    });

    test("accepts loopback binds written as localhost or ::1", () => {
      // The bound address itself is what decides whether the check applies.
      assert.equal(isHostHeaderAllowed("localhost:8080", "localhost"), true);
      assert.equal(isHostHeaderAllowed("[::1]:8080", "::1"), true);
      assert.equal(isHostHeaderAllowed("ddns.example:8080", "::1"), false);
    });
  });

  describe("non-loopback bind (LAN deployment)", () => {
    test("accepts any Host — access stays token-gated", () => {
      assert.equal(isHostHeaderAllowed("192.168.1.5:8080", "0.0.0.0"), true);
      assert.equal(
        isHostHeaderAllowed("ddns.example:8080", "192.168.1.5"),
        true,
      );
      assert.equal(isHostHeaderAllowed(undefined, "0.0.0.0"), true);
    });
  });

  test("no bound host configured disables the check", () => {
    assert.equal(isHostHeaderAllowed("ddns.example:8080", undefined), true);
  });
});
