// Regression tests for the web-search result card renderer in
// public/toolCards.js — lifted with the real classic-script source the same
// way webIssueFixes.test.ts lifts app.js helpers, so the production code
// (not a re-implementation) is what runs.
//
// Also covers the diff-panel extraction (#1160): a Shell tool result is an
// object `{stdout, stderr, exit_code, output}` (bash_tool.rs), and the
// `tool_result` handler used to `JSON.stringify` it before sniffing for a
// diff, collapsing every newline into a literal `\n` — the panel then
// rendered one escaped line instead of diff lines.
import { describe, test } from "node:test";
import { JSDOM } from "jsdom";
import assert from "node:assert/strict";
import fs from "node:fs";

const TOOL_CARDS = fs.readFileSync(
  new URL("../public/toolCards.js", import.meta.url),
  "utf8",
);
const DIFF_PANEL = fs.readFileSync(
  new URL("../public/diffPanel.js", import.meta.url),
  "utf8",
);
const APP = fs.readFileSync(
  new URL("../public/app.js", import.meta.url),
  "utf8",
);

/** Lift a classic-script function so it can be called like the browser does. */
function lift(source: string, name: string): any {
  const at = source.indexOf("function " + name + "(");
  assert.ok(at > 0, `${name} must exist in the source`);
  const start = source.lastIndexOf("\n", at) + 1;
  let depth = 0;
  for (let i = source.indexOf("{", at); i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}" && --depth === 0) {
      const src = source.slice(start, i + 1);
      return new Function(`${src}\nreturn ${name};`)();
    }
  }
  throw new assert.AssertionError({ message: `${name} is not brace-balanced` });
}

/**
 * Lift a function together with the sibling helpers it closes over
 * (`toolOutputText` needs `isShellToolName`; `showDiffPreview` needs
 * `diffFileSections`). The helpers are lifted from the same source, in
 * source order, into one function scope — the production code still runs,
 * only the browser's shared script scope is reproduced.
 */
function liftWithDeps(source: string, name: string, deps: string[]): any {
  const parts = deps.map((d) => {
    const at = source.indexOf("function " + d + "(");
    assert.ok(at > 0, `${d} must exist in the source`);
    const start = source.lastIndexOf("\n", at) + 1;
    let depth = 0;
    for (let i = source.indexOf("{", at); i < source.length; i++) {
      if (source[i] === "{") depth++;
      else if (source[i] === "}" && --depth === 0)
        return source.slice(start, i + 1);
    }
    throw new assert.AssertionError({
      message: `${d} is not brace-balanced`,
    });
  });
  const main = lift(source, name) as unknown as { toString(): string };
  return new Function(
    `${parts.join("\n")}\n${main.toString()}\nreturn ${name};`,
  )();
}

describe("web-search result card href guard", () => {
  const renderWebSearchResults = lift(TOOL_CARDS, "renderWebSearchResults");
  // The real esc() the page passes in (app.js), lifted rather than mirrored so
  // the tests pin the production contract: safeHref picks the value, esc makes
  // it attribute-safe.
  const esc = lift(APP, "esc");
  const el = { className: "", innerHTML: "", ownerDocument: {} as Document };

  test("a javascript: URL collapses to a # href", () => {
    el.innerHTML = "";
    const rendered = renderWebSearchResults(
      el,
      {
        results: [{ url: "javascript:alert(1)", title: "evil", snippet: "s" }],
      },
      esc,
    );
    assert.equal(rendered, true);
    assert.ok(!el.innerHTML.includes("javascript:"), el.innerHTML);
    assert.ok(el.innerHTML.includes('href="#"'), el.innerHTML);
  });

  test("an http(s) URL is rendered as-is", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "https://example.test/doc", title: "doc", snippet: "s" },
          { url: "http://example.test/other", title: "other", snippet: "s" },
        ],
      },
      esc,
    );
    assert.ok(el.innerHTML.includes('href="https://example.test/doc"'));
    assert.ok(el.innerHTML.includes('href="http://example.test/other"'));
  });

  test("protocol-relative and unknown schemes are refused too", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "//example.test/path", title: "proto-relative", snippet: "" },
          { url: "data:text/html,hi", title: "data", snippet: "" },
        ],
      },
      esc,
    );
    assert.equal((el.innerHTML.match(/href="#"/g) ?? []).length, 2);
  });

  test("mixed case and control-character obfuscation are refused", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "JaVaScRiPt:alert(1)", title: "mixed case", snippet: "" },
          { url: "\tjavascript:alert(1)", title: "tab prefix", snippet: "" },
        ],
      },
      esc,
    );
    assert.equal((el.innerHTML.match(/href="#"/g) ?? []).length, 2);
    assert.ok(!/alert\(1\)/.test(el.innerHTML), el.innerHTML);
  });

  test("an uppercase scheme is still allowed", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          { url: "HTTPS://EXAMPLE.COM/x", title: "upper", snippet: "" },
        ],
      },
      esc,
    );
    assert.ok(el.innerHTML.includes('href="HTTPS://EXAMPLE.COM/x"'));
  });

  test("markup metacharacters inside an http(s) URL cannot break the attribute", () => {
    el.innerHTML = "";
    renderWebSearchResults(
      el,
      {
        results: [
          {
            url: 'https://example.com/"><img src=x onerror=alert(1)>',
            title: "injection",
            snippet: "",
          },
        ],
      },
      esc,
    );
    // The scheme passes, but esc() must keep the value inside the attribute:
    // no raw quote closes the href, no raw tag is injected.
    assert.ok(!el.innerHTML.includes("<img src=x"), el.innerHTML);
    assert.ok(el.innerHTML.includes("&quot;&gt;&lt;img"), el.innerHTML);
    assert.ok(
      el.innerHTML.includes('href="https://example.com/&quot;'),
      el.innerHTML,
    );
  });
});

describe("diff panel text extraction (#1160)", () => {
  const toolOutputText = liftWithDeps(TOOL_CARDS, "toolOutputText", [
    "isShellToolName",
  ]);
  const diffFileSections = lift(DIFF_PANEL, "diffFileSections");

  // The real `git diff` text a Shell run returns, and the real Shell result
  // shape wrapping it (bash_tool.rs): stdout/stderr/exit_code/output.
  const DIFF = [
    "diff --git a/bun.lock b/bun.lock",
    "index 111..222 100644",
    "--- a/bun.lock",
    "+++ b/bun.lock",
    "@@ -1,3 +1,3 @@",
    '-{"lockfileVersion":0,"packages":{"a":{}}}',
    '+{"lockfileVersion":1,"packages":{"b":{}}}',
    "diff --git a/src/app.ts b/src/app.ts",
    "index 333..444 100644",
    "--- a/src/app.ts",
    "+++ b/src/app.ts",
    "@@ -10,2 +10,3 @@",
    " const x = 1;",
    "+const y = 2;",
  ].join("\n");
  const shellOutput = {
    stdout: DIFF + "\n",
    stderr: "",
    exit_code: 0,
    output: DIFF + "\n",
  };

  test("a Shell object result yields its real diff text, newlines intact", () => {
    const text = toolOutputText("Shell", shellOutput);
    assert.equal(text, DIFF + "\n");
    // The symptom: escaped JSON the old gate fed the panel.
    assert.ok(!text.includes("\\n"), "no literal \\n escapes");
    assert.ok(!text.includes('\\"'), "no escaped quotes");
    assert.ok(text.startsWith("diff --git a/bun.lock"), text.slice(0, 40));
  });

  test("the diff sniff fires on the extracted text", () => {
    const outStr = toolOutputText("Shell", shellOutput);
    assert.ok(
      outStr.includes("@@") ||
        outStr.startsWith("diff --git") ||
        outStr.includes("--- a/") ||
        outStr.includes("+++ b/"),
    );
    // And it does not fire for a non-diff Shell result (no false panel).
    const plain = toolOutputText("Shell", {
      stdout: "hello\n",
      stderr: "",
      exit_code: 0,
      output: "hello\n",
    });
    assert.ok(
      !(
        plain.includes("@@") ||
        plain.startsWith("diff --git") ||
        plain.includes("--- a/") ||
        plain.includes("+++ b/")
      ),
    );
  });

  test("a plain-string result passes through unchanged", () => {
    assert.equal(toolOutputText("Shell", DIFF), DIFF);
    assert.equal(toolOutputText("Bash", DIFF), DIFF);
  });

  test("combined output wins over stdout when both are present (#1160 review F1)", () => {
    // Every other fixture sets stdout === output, which cannot distinguish
    // the priority: swapping the fields must fail somewhere. bash_tool.rs
    // builds `output` as the COMBINED stream (stdout+stderr), so it wins.
    const combined = toolOutputText("Shell", {
      stdout: "noise-only line\n",
      stderr: "",
      exit_code: 0,
      output: DIFF + "\n",
    });
    assert.equal(combined, DIFF + "\n");
  });

  test("a stdout-only Shell result (no combined output field) still extracts", () => {
    assert.equal(
      toolOutputText("Shell", { stdout: DIFF, stderr: "", exit_code: 0 }),
      DIFF,
    );
  });

  test("sections split per file with path, counts and hunks", () => {
    const sections = diffFileSections(DIFF);
    assert.equal(sections.length, 2);
    assert.equal(sections[0].path, "bun.lock");
    assert.equal(sections[0].add, 1);
    assert.equal(sections[0].del, 1);
    assert.equal(sections[0].hunks, 1);
    assert.equal(sections[1].path, "src/app.ts");
    // Paths with spaces survive (slice, not split, on the +++ b/ prefix).
    const spaced = diffFileSections(
      "diff --git a/my file.txt b/my file.txt\n+++ b/my file.txt\n@@ -1 +1 @@\n+x",
    );
    assert.equal(spaced[0].path, "my file.txt");
    assert.equal(sections[1].add, 1);
    assert.equal(sections[1].del, 0);
    assert.equal(sections[1].hunks, 1);
  });

  test("the app.js tool_result gate extracts via toolOutputText, never stringifies", () => {
    // Source pin: the gate must go through the extraction helper. If this
    // regresses to JSON.stringify(e.output), the escaped-blob symptom
    // returns silently — no other test drives the live handler.
    assert.match(
      APP,
      /const outStr = toolOutputText\(e\.tool_name, e\.output\);/,
    );
    assert.ok(
      !/JSON\.stringify\(e\.output/.test(APP),
      "app.js must not stringify the tool output for the diff gate",
    );
  });

  test("the module-guard stub keeps the string case (dead toolCards degrades, not escapes)", () => {
    // Behavioral, through the REAL guard: a dead bundle must keep the
    // plain-string case and yield "" for objects — a stub body change to
    // JSON.stringify would pass a source-text pin but fails here.
    const dom = new JSDOM("", {
      runScripts: "outside-only",
      url: "https://example.invalid/",
    });
    dom.window.eval(
      fs.readFileSync(
        new URL("../public/moduleGuard.js", import.meta.url),
        "utf8",
      ),
    );
    const guard = dom.window.KervanModuleGuard?.create({
      setStatus: () => {},
      addSystemMessage: () => {},
      esc: (s: unknown) => String(s ?? ""),
      isBooted: () => true,
    });
    assert.ok(guard, "real module guard must load");
    const stub = guard.loadModule("toolCards.js", undefined, {});
    assert.equal(stub.toolOutputText("Shell", DIFF), DIFF);
    assert.equal(
      stub.toolOutputText("Shell", { stdout: DIFF, output: DIFF }),
      "",
    );
    assert.equal(stub.toolOutputText("Shell", null), "");
  });

  test("non-string fields never reach the gate (#1160 review #1)", () => {
    // toolOutputText must only ever return a string: an array content block
    // (MCP image) or a nested object would crash the gate's .includes sniff.
    assert.equal(
      toolOutputText("Custom", { content: [{ type: "text", text: DIFF }] }),
      "",
    );
    assert.equal(
      toolOutputText("Shell", { output: { nested: DIFF }, stdout: DIFF }),
      DIFF,
    );
    assert.equal(toolOutputText("Shell", { output: 42, stdout: DIFF }), DIFF);
    assert.equal(toolOutputText("Shell", null), "");
    assert.equal(toolOutputText("Shell", undefined), "");
  });

  test("a preamble section does not steal the open slot (#1160 review #3)", () => {
    const withPreamble = [
      "commit abc123",
      "Author: Someone <s@x>",
      "",
      DIFF,
    ].join("\n");
    const sections = diffFileSections(withPreamble);
    // Section 0 = headerless preamble; the first FILE section is index 1.
    assert.equal(sections[0].header, "");
    assert.equal(sections[1].path, "bun.lock");
    // The open-slot rule itself is pinned by the rendered jsdom test below
    // (a preamble must not steal it); here only the section SHAPE matters.
    assert.equal(sections[1].header.startsWith("diff --git"), true);
  });

  test("++ / -- content lines inside a hunk are counted (#1160 review #4)", () => {
    const tricky = [
      "diff --git a/f b/f",
      "--- a/f",
      "+++ b/f",
      "@@ -1,2 +1,2 @@",
      "-old",
      "++++not a marker",
      "----also not",
      "+new",
    ].join("\n");
    const [sec] = diffFileSections(tricky);
    assert.equal(sec.add, 2, "++++ line counts as an added line");
    assert.equal(sec.del, 2, "---- line counts as a deleted line");
  });

  test("stderr-only Shell diffs still extract (combined output) (#1160 review #8)", () => {
    const out = toolOutputText("Shell", {
      stdout: "",
      stderr: DIFF + "\n",
      exit_code: 0,
      output: DIFF + "\n",
    });
    assert.equal(out, DIFF + "\n");
  });

  describe("diff panel rendering (jsdom, #1160 review: no test drove the panel)", () => {
    test("showDiffPreview renders per-file sections, first open, copy keeps raw text", async () => {
      const dom = new JSDOM(
        [
          '<div id="diff-panel" class="hidden">',
          '  <span id="diff-title"></span>',
          '  <button id="btn-copy-diff">Copy</button>',
          '  <button id="btn-close-diff">Close</button>',
          '  <div id="diff-content"></div>',
          "</div>",
        ].join("\n"),
        { runScripts: "outside-only", url: "https://example.invalid/" },
      );
      dom.window.eval(DIFF_PANEL);
      const panel = (
        dom.window as unknown as {
          KervanDiffPanel: {
            create: (d: Record<string, unknown>) => {
              showDiffPreview: (t: string, d: string) => void;
            };
          };
        }
      ).KervanDiffPanel.create({
        $: (id: string) => dom.window.document.getElementById(id),
      });
      // Capture clipboard writes (jsdom has no navigator.clipboard).
      let copied = "";
      Object.defineProperty(dom.window.navigator, "clipboard", {
        value: {
          writeText: async (t: string) => {
            copied = t;
          },
        },
        configurable: true,
      });

      const DIFF2 = [
        "diff --git a/bun.lock b/bun.lock",
        "index 111..222 100644",
        "--- a/bun.lock",
        "+++ b/bun.lock",
        "@@ -1,3 +1,3 @@",
        '-{"lockfileVersion":0}',
        '+{"lockfileVersion":1}',
        "diff --git a/src/app.ts b/src/app.ts",
        "--- a/src/app.ts",
        "+++ b/src/app.ts",
        "@@ -10,2 +10,3 @@",
        "+const y = 2;",
      ].join("\n");
      panel.showDiffPreview("Tool Diff: Shell", DIFF2);

      const doc = dom.window.document;
      const panelEl = doc.getElementById("diff-panel")!;
      assert.equal(panelEl.classList.contains("hidden"), false, "panel opens");
      assert.equal(
        doc.getElementById("diff-title")!.textContent,
        "Tool Diff: Shell",
      );
      const sections = doc.querySelectorAll("details.diff-file");
      assert.equal(sections.length, 2, "one section per file");
      // First section open, second collapsed.
      assert.ok(
        sections[0].hasAttribute("open"),
        "first file section starts open",
      );
      assert.equal(sections[1].hasAttribute("open"), false);
      const heads = [...doc.querySelectorAll(".diff-file-name")].map(
        (e) => e.textContent,
      );
      assert.deepEqual(heads, ["bun.lock", "src/app.ts"]);
      const metas = [...doc.querySelectorAll(".diff-file-meta")].map(
        (e) => e.textContent,
      );
      assert.match(metas[0] || "", /\+1 \u22121 \u00B7 1 hunk/, metas[0]);
      // Ampersand/quote-heavy real JSON line renders as one line, unescaped.
      const addLines = [...doc.querySelectorAll(".diff-line-add")].map(
        (e) => e.textContent,
      );
      assert.ok(
        addLines.includes('+{"lockfileVersion":1}'),
        addLines.join("|"),
      );
      const bodyText = doc.getElementById("diff-content")!.textContent || "";
      assert.ok(
        !bodyText.includes("\\n"),
        "no literal \\n escapes in the panel",
      );

      // Copy yields the raw unified diff (not the sectioned DOM).
      doc.getElementById("btn-copy-diff")!.click();
      await new Promise((r) => setTimeout(r, 10));
      assert.equal(copied, DIFF2);

      // Close hides the panel.
      doc.getElementById("btn-close-diff")!.click();
      assert.equal(panelEl.classList.contains("hidden"), true);
    });

    test("a preamble keeps the first FILE section open (#1160 review #3, rendered)", () => {
      const dom = new JSDOM(
        '<div id="diff-panel" class="hidden"><span id="diff-title"></span><div id="diff-content"></div></div>',
        { runScripts: "outside-only", url: "https://example.invalid/" },
      );
      dom.window.eval(DIFF_PANEL);
      const panel = (
        dom.window as unknown as {
          KervanDiffPanel: {
            create: (d: Record<string, unknown>) => {
              showDiffPreview: (t: string, d: string) => void;
            };
          };
        }
      ).KervanDiffPanel.create({
        $: (id: string) => dom.window.document.getElementById(id),
      });
      panel.showDiffPreview(
        "log",
        [
          "commit abc123",
          "Author: S <s@x>",
          "",
          "diff --git a/f b/f",
          "--- a/f",
          "+++ b/f",
          "@@ -1 +1 @@",
          "+x",
        ].join("\n"),
      );
      const sections = [
        ...dom.window.document.querySelectorAll("details.diff-file"),
      ];
      assert.equal(sections.length, 2, "preamble + one file");
      assert.equal(
        sections[0].hasAttribute("open"),
        false,
        "preamble stays collapsed",
      );
      assert.ok(
        sections[1].hasAttribute("open"),
        "first file section is the open one",
      );
    });
  });
});
