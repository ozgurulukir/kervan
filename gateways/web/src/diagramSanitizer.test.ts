import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { JSDOM } from "jsdom";

// Same cwd-tolerant resolution as server.test.ts (tests run from the
// repo root or from gateways/web).
const publicDir = fs.existsSync(path.resolve("gateways/web/public/app.js"))
  ? path.resolve("gateways/web/public")
  : path.resolve("public");
const appPath = path.join(publicDir, "app.js");
const themesPath = path.join(publicDir, "themes.js");

type Purify = { sanitize: (input: string, config?: unknown) => string };

/** The shipped DOMPurify bundle, evaluated in a jsdom window. */
function loadPurify(): Purify {
  const dom = new JSDOM("<!doctype html><body></body>", {
    runScripts: "outside-only",
  });
  dom.window.eval(
    fs.readFileSync(path.join(publicDir, "vendor/purify.min.js"), "utf-8"),
  );
  const purify = (dom.window as unknown as { DOMPurify?: Purify }).DOMPurify;
  assert.ok(purify, "vendor/purify.min.js must define window.DOMPurify");
  return purify;
}

/**
 * Extract `sanitizeDiagramSvg` from app.js and bind the DOMPurify global it
 * closes over, so the sanitizer can run outside a browser.
 */
function loadSanitizer(purify?: unknown): (svg: unknown) => string {
  const code = fs.readFileSync(appPath, "utf-8");
  const match = code.match(/function sanitizeDiagramSvg\(svg\) \{[\s\S]*?\n\}/);
  assert.ok(match, "sanitizeDiagramSvg must exist in app.js");
  return new Function("DOMPurify", `${match[0]}\nreturn sanitizeDiagramSvg;`)(
    purify,
  ) as (svg: unknown) => string;
}

describe("sanitizeDiagramSvg (#468 finding 4)", () => {
  test("strips script elements from rendered diagram output", () => {
    const sanitize = loadSanitizer(loadPurify());
    const out = sanitize(
      '<svg><script>alert("xss")</script><rect width="1" height="1"/></svg>',
    );
    assert.doesNotMatch(out, /<script/i);
    assert.match(out, /<rect/);
  });

  test("strips event-handler attributes", () => {
    const sanitize = loadSanitizer(loadPurify());
    const out = sanitize(
      '<svg onload="alert(1)"><rect onmouseover="alert(2)" width="1"/></svg>',
    );
    assert.doesNotMatch(out, /\son[a-z]+\s*=/i);
    assert.match(out, /<rect/);
  });

  test("strips script-bearing URL schemes from link attributes", () => {
    const sanitize = loadSanitizer(loadPurify());
    const out = sanitize(
      '<svg><a href="javascript:alert(1)"><text>x</text></a>' +
        '<image xlink:href="vbscript:run()" /></svg>',
    );
    assert.doesNotMatch(out, /javascript:/i);
    assert.doesNotMatch(out, /vbscript:/i);
    // data: image hrefs are legitimate (CSP img-src allows data:) - kept.
    const kept = sanitize(
      '<svg><image href="data:image/png;base64,AAA"/></svg>',
    );
    assert.match(kept, /data:image\/png/);
  });

  test("keeps benign diagram SVG intact", () => {
    const sanitize = loadSanitizer(loadPurify());
    const out = sanitize(
      '<svg xmlns="http://www.w3.org/2000/svg" id="m1" width="100">' +
        '<g class="node"><rect rx="5"/><text x="10">Build</text></g></svg>',
    );
    assert.match(out, /<svg[^>]*id="m1"/);
    assert.match(out, /<rect rx="5"/);
    assert.match(out, /Build/);
  });

  test("runs the DOMPurify SVG profile when the sanitizer is present", () => {
    const calls: Array<{ input: string; config: unknown }> = [];
    const fake: Purify = {
      sanitize: (input: string, config: unknown) => {
        calls.push({ input, config });
        return input;
      },
    };
    loadSanitizer(fake)("<svg><rect/></svg>");
    assert.equal(calls.length, 1);
    const profile = calls[0].config as { USE_PROFILES?: { svg?: boolean } };
    assert.equal(profile.USE_PROFILES?.svg, true);
  });

  test("fails closed when DOMPurify is unavailable", () => {
    // No sanitizer bundle: nothing is rendered, and the caller keeps the
    // diagram source text. A regex fallback cannot be complete, so refusing
    // beats a partial scrub (see the comment on the function in app.js).
    assert.equal(loadSanitizer(undefined)("<svg><rect/></svg>"), "");
    assert.equal(
      loadSanitizer({ notASanitizer: true })("<svg><rect/></svg>"),
      "",
    );
  });
});

describe("mermaid security level is strict at both init sites (#468)", () => {
  test("themes.js (the effective init) uses securityLevel strict", () => {
    const code = fs.readFileSync(themesPath, "utf-8");
    assert.doesNotMatch(code, /securityLevel:\s*"loose"/);
    assert.match(code, /securityLevel:\s*"strict"/);
  });

  test("the lazy-load fallback init uses securityLevel strict (#715)", () => {
    // app.js no longer initialises mermaid: the bundle is fetched on first
    // diagram, so the guarded fallback lives with the loader. app.js must not
    // re-introduce a second, unguarded init site.
    const app = fs.readFileSync(appPath, "utf-8");
    assert.doesNotMatch(app, /mermaid\.initialize\(/);
    const loader = fs.readFileSync(
      path.join(publicDir, "vendor-loader.js"),
      "utf-8",
    );
    assert.doesNotMatch(loader, /securityLevel:\s*"loose"/);
    assert.match(loader, /securityLevel:\s*"strict"/);
  });

  test("every mermaid SVG innerHTML sink is sanitized", () => {
    // #770 moved the graph panel sink into its own bundle.
    const code =
      fs.readFileSync(appPath, "utf-8") +
      "\n" +
      fs.readFileSync(path.join(publicDir, "graphVisualizer.js"), "utf-8");
    // The markdown diagram sink assigns a value that came from the sanitizer,
    // and refuses to render at all when the sanitizer is unavailable.
    assert.match(code, /const safe = sanitizeDiagramSvg\(svg\);/);
    assert.match(code, /if \(!safe\) throw new Error\(/);
    assert.match(code, /wrapper\.innerHTML = safe;/);
    // The graph panel sink sanitizes inline.
    assert.match(
      code,
      /mermaidOutput\.innerHTML\s*=\s*sanitizeDiagramSvg\(svg\)/,
    );
    // No diagram sink may receive the raw render output.
    assert.doesNotMatch(code, /innerHTML\s*=\s*svg\b/);
  });

  test("the permission dialog never sends a rule from the browser", () => {
    const code = fs.readFileSync(appPath, "utf-8");
    const dlg = code.match(/action: "permission"[\s\S]*?\}\)/);
    assert.ok(dlg, "permission action send site expected");
    assert.doesNotMatch(dlg[0], /rule:/);
  });
});
