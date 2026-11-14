import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { securityResponseHeaders } from "./securityHeaders.js";

describe("securityResponseHeaders", () => {
  test("always sets the core trio", () => {
    const h = securityResponseHeaders();
    assert.equal(h["Referrer-Policy"], "no-referrer");
    assert.equal(h["X-Content-Type-Options"], "nosniff");
    assert.ok(h["Content-Security-Policy"]);
  });

  test("CSP blocks framing and scopes scripts to self + pinned CDNs", () => {
    const csp = securityResponseHeaders()["Content-Security-Policy"];
    assert.ok(csp.includes("frame-ancestors 'none'"));
    assert.ok(csp.includes("default-src 'self'"));
    // Only the origins actually referenced by index.html may serve scripts.
    assert.ok(csp.includes("https://cdn.jsdelivr.net"));
    assert.ok(csp.includes("https://cdnjs.cloudflare.com"));
    for (const origin of [
      "https://evil.example",
      "http://localhost:8080",
      "https://unpkg.com",
    ]) {
      assert.ok(!csp.includes(origin), origin);
    }
  });

  test("every CDN origin referenced by index.html is covered by the CSP", () => {
    // Keep index.html and the CSP in lockstep: any new third-party origin
    // must be added to securityResponseHeaders() (and pinned with SRI).
    const html = fs.readFileSync(
      new URL("../public/index.html", import.meta.url),
      "utf-8",
    );
    const urls = [...html.matchAll(/(src|href)="(https:\/\/[^"]+)"/g)].map(
      (m) => new URL(m[2]).origin,
    );
    assert.ok(urls.length > 0, "expected CDN references in index.html");
    const csp = securityResponseHeaders()["Content-Security-Policy"];
    const scriptStyleOrigins = csp
      .split(/;\s*/)
      .filter((d) => d.startsWith("script-src") || d.startsWith("style-src"))
      .join(" ");
    for (const origin of new Set(urls)) {
      assert.ok(
        scriptStyleOrigins.includes(origin),
        `CSP does not cover ${origin}`,
      );
    }
  });
});
