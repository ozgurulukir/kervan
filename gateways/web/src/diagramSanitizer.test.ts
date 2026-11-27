import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

// Same cwd-tolerant resolution as server.test.ts (tests run from the
// repo root or from gateways/web).
const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
  ? path.resolve("gateways/web/public/app.js")
  : path.resolve("public/app.js");
const themesPath = fs.existsSync(path.resolve("gateways/web/public/themes.js"))
  ? path.resolve("gateways/web/public/themes.js")
  : path.resolve("public/themes.js");

function loadSanitizer(): (svg: unknown) => string {
  const code = fs.readFileSync(appPath, "utf-8");
  const match = code.match(/function sanitizeDiagramSvg\(svg\) \{[\s\S]*?\n\}/);
  assert.ok(match, "sanitizeDiagramSvg must exist in app.js");
  return new Function(`${match[0]}\nreturn sanitizeDiagramSvg;`)() as (
    svg: unknown,
  ) => string;
}

describe("sanitizeDiagramSvg (#468 finding 4)", () => {
  test("strips script elements from rendered diagram output", () => {
    const sanitize = loadSanitizer();
    const out = sanitize(
      '<svg><script>alert("xss")</script><rect width="1" height="1"/></svg>',
    );
    assert.doesNotMatch(out, /<script/i);
    assert.match(out, /<rect/);
  });

  test("strips event-handler attributes", () => {
    const sanitize = loadSanitizer();
    const out = sanitize(
      '<svg onload="alert(1)"><rect onmouseover="alert(2)" width="1"/></svg>',
    );
    assert.doesNotMatch(out, /\son[a-z]+\s*=/i);
    assert.match(out, /<rect/);
  });

  test("strips script-bearing URL schemes from link attributes", () => {
    const sanitize = loadSanitizer();
    const out = sanitize(
      '<svg><a href="javascript:alert(1)"><text>x</text></a>' +
        '<image xlink:href="vbscript:run()" /></svg>',
    );
    assert.doesNotMatch(out, /javascript:/i);
    assert.doesNotMatch(out, /vbscript:/i);
    // data: image hrefs are legitimate (CSP img-src allows data:) — kept.
    const kept = sanitize(
      '<svg><image href="data:image/png;base64,AAA"/></svg>',
    );
    assert.match(kept, /data:image\/png/);
  });

  test("passes benign diagram SVG through unchanged", () => {
    const sanitize = loadSanitizer();
    const svg =
      '<svg xmlns="http://www.w3.org/2000/svg" id="m1" width="100">' +
      '<g class="node"><rect rx="5"/><text x="10">Build</text></g></svg>';
    assert.equal(sanitize(svg), svg);
  });

  test("runs the DOMPurify SVG profile when the sanitizer is present", () => {
    const code = fs.readFileSync(appPath, "utf-8");
    const match = code.match(
      /function sanitizeDiagramSvg\(svg\) \{[\s\S]*?\n\}/,
    );
    assert.ok(match);
    const calls: Array<{ input: string; config: unknown }> = [];
    const fake = {
      sanitize: (input: string, config: unknown) => {
        calls.push({ input, config });
        return input;
      },
    };
    // Bind the fake sanitizer via the factory parameter — the extracted
    // function closes over the factory's DOMPurify binding.
    const fn = new Function(
      "DOMPurify",
      `${match[0]}\nreturn sanitizeDiagramSvg;`,
    )(fake) as (svg: unknown) => string;
    fn("<svg><rect/></svg>");
    assert.equal(calls.length, 1);
    const profile = calls[0].config as { USE_PROFILES?: { svg?: boolean } };
    assert.equal(profile.USE_PROFILES?.svg, true);
  });

  test("degrades to the string pass when DOMPurify is unavailable", () => {
    const sanitize = loadSanitizer();
    // No DOMPurify global in Node — the string passes alone must still
    // neutralize every dangerous construct.
    const out = sanitize(
      '<svg><script>alert(1)</script><rect onload="alert(2)" width="1"/></svg>',
    );
    assert.doesNotMatch(out, /<script|onload/i);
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
      path.join(path.dirname(appPath), "vendor-loader.js"),
      "utf-8",
    );
    assert.doesNotMatch(loader, /securityLevel:\s*"loose"/);
    assert.match(loader, /securityLevel:\s*"strict"/);
  });

  test("every mermaid SVG innerHTML sink is sanitized", () => {
    // #770 moved the graph panel sink into its own bundle.
    const graphPath = appPath.replace(/app\.js$/, "graphVisualizer.js");
    const code =
      fs.readFileSync(appPath, "utf-8") +
      "\n" +
      fs.readFileSync(graphPath, "utf-8");
    // The two diagram sinks (markdown code blocks + graph panel).
    assert.match(code, /wrapper\.innerHTML\s*=\s*sanitizeDiagramSvg\(svg\)/);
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
