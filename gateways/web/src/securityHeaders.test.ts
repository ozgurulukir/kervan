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

  test("CSP blocks framing and scopes script/style to self only", () => {
    const csp = securityResponseHeaders()["Content-Security-Policy"];
    assert.ok(csp.includes("frame-ancestors 'none'"));
    assert.ok(csp.includes("default-src 'self'"));
    assert.ok(csp.includes("script-src 'self'"));
    // #468 finding 3: no CDN origins anywhere in the policy — a policy
    // cannot bind subresource integrity, so any injected tag pointing at a
    // public CDN (one of which serves arbitrary published package content)
    // would execute.
    for (const origin of [
      "https://cdn.jsdelivr.net",
      "https://cdnjs.cloudflare.com",
      "https://evil.example",
      "http://localhost:8080",
      "https://unpkg.com",
    ]) {
      assert.ok(!csp.includes(origin), origin);
    }
  });

  test("no CSP directive permits a third-party origin at all", () => {
    const csp = securityResponseHeaders()["Content-Security-Policy"];
    assert.doesNotMatch(csp, /https?:\/\//);
  });
});

describe("vendored static assets (#468)", () => {
  // Same cwd-tolerant resolution as server.test.ts (tests run from the
  // repo root or from gateways/web).
  const publicDir = fs.existsSync(path.resolve("gateways/web/public"))
    ? path.resolve("gateways/web/public")
    : path.resolve("public");

  test("every previously CDN-loaded asset exists under public/vendor", () => {
    for (const f of [
      "marked.min.js",
      "highlight.min.js",
      "hljs-github.min.css",
      "hljs-github-dark.min.css",
      "mermaid.min.js",
      "purify.min.js",
      "html2pdf.bundle.min.js",
    ]) {
      const p = path.join(publicDir, "vendor", f);
      assert.ok(fs.existsSync(p), `missing vendored asset: ${f}`);
      assert.ok(fs.statSync(p).size > 0, `empty vendored asset: ${f}`);
    }
  });

  test("index.html references no third-party origin", () => {
    // Keep index.html and the CSP in lockstep: scripts/styles may only come
    // from 'self' now, so any http(s) src/href in the entry page would be
    // dead (blocked) or a policy violation waiting to happen.
    const html = fs.readFileSync(path.join(publicDir, "index.html"), "utf-8");
    const urls = [...html.matchAll(/(src|href)="(https?:\/\/[^"]+)"/g)].map(
      (m) => m[2],
    );
    assert.deepEqual(urls, [], "entry page must not reference CDN origins");
    // Critical-path bundles stay eager: every message render needs the
    // markdown parser, the highlighter and the sanitizer.
    for (const f of [
      "vendor/marked.min.js",
      "vendor/highlight.min.js",
      "vendor/purify.min.js",
      "vendor-loader.js",
    ]) {
      assert.ok(html.includes(`src="${f}"`), `index.html must load ${f}`);
    }
    // mermaid and html2pdf are fetched on first use (#715) — still same-origin,
    // still covered by the CSP; the loader is where their names must appear.
    const loader = fs.readFileSync(
      path.join(publicDir, "vendor-loader.js"),
      "utf-8",
    );
    assert.match(loader, /vendor\/mermaid\.min\.js/);
    assert.match(loader, /vendor\/html2pdf\.bundle\.min\.js/);
    assert.doesNotMatch(html, /src="vendor\/mermaid\.min\.js"/);
  });

  test("app.js emits no inline event handlers (onclick=) in HTML templates (#535)", () => {
    const appJs = fs.readFileSync(path.join(publicDir, "app.js"), "utf-8");
    const inlineHandlers = [...appJs.matchAll(/\bon[a-z]+\s*=\s*["']/gi)].map(
      (m) => m[0],
    );
    assert.deepEqual(
      inlineHandlers,
      [],
      "app.js must not contain inline event handler attributes like onclick= (blocked by CSP script-src 'self')",
    );
  });
});
