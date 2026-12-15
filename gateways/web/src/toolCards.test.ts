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
//
// And the on-demand opening (#1164): the same diff used to sit verbatim in
// the transcript card AND auto-open the right-hand panel, so one `git diff`
// painted the screen twice. Now the card collapses a diff result to a
// `+N −M · K files · K hunks` summary plus a `View diff` button, and the
// panel opens only from that click.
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
    // The gate lives in diffPanel.js since #1164 (lifted, production code).
    const looksLikeDiff = lift(DIFF_PANEL, "looksLikeDiff");
    const outStr = toolOutputText("Shell", shellOutput);
    assert.equal(looksLikeDiff(outStr), true);
    // And it does not fire for a non-diff Shell result (no false panel).
    const plain = toolOutputText("Shell", {
      stdout: "hello\n",
      stderr: "",
      exit_code: 0,
      output: "hello\n",
    });
    assert.equal(looksLikeDiff(plain), false);
    // A bare `@@` substring (e.g. `grep "@@"` output) must NOT collapse the
    // card behind a mislabeled summary.
    assert.equal(looksLikeDiff("a@@b\n"), false);
    assert.equal(looksLikeDiff('src/x.ts:1: const s = "@@";\n'), false);
    // Prose pairs and mid-line markers never fire — every arm must start a
    // line.
    assert.equal(looksLikeDiff("@@ deploy @@ done\n"), false);
    assert.equal(looksLikeDiff("see --- a/file and +++ b/file above\n"), false);
    assert.equal(looksLikeDiff("quoted +++ b/x in prose\n"), false);
    // A real hunk header still fires even without any file marker.
    assert.equal(looksLikeDiff("@@ -1 +1 @@\n+x\n"), true);
    assert.equal(looksLikeDiff("@@ -1,2 +3,4 @@ fn()\n+x\n"), true);
    // A deleted `-- ` content line (renders `--- ...` inside a headerless
    // hunk) is not a boundary: the gate fires on the real markers, and the
    // summary counts it as the deletion it is.
    const sqlComment = [
      "--- a/q.sql",
      "+++ b/q.sql",
      "@@ -1,3 +1,2 @@",
      " -- keep",
      "--- drop this comment",
      "-old",
      "+new",
    ].join("\n");
    assert.equal(looksLikeDiff(sqlComment), true);
    const sqlSummary = liftWithDeps(DIFF_PANEL, "diffSummary", [
      "diffFileSections",
    ])(sqlComment);
    assert.deepEqual(JSON.parse(JSON.stringify(sqlSummary)), {
      add: 1,
      del: 2,
      files: 1,
      hunks: 1,
      label: "+1 \u22122 \u00B7 1 file \u00B7 1 hunk",
    });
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

  test("adjacent ---/+++ content lines inside a hunk stay content", () => {
    const headerless = [
      "--- old.txt",
      "+++ new.txt",
      "@@ -1,3 +1,3 @@",
      " keep",
      "--- old comment",
      "+++ new comment",
      " keep2",
    ].join("\n");
    const sections = diffFileSections(headerless);
    assert.equal(sections.length, 1, "no phantom file section");
    assert.equal(sections[0].path, "new.txt");
    assert.equal(sections[0].add, 1);
    assert.equal(sections[0].del, 1);
    assert.equal(sections[0].hunks, 1);
    const summary = liftWithDeps(DIFF_PANEL, "diffSummary", [
      "diffFileSections",
    ])(headerless);
    assert.deepEqual(JSON.parse(JSON.stringify(summary)), {
      add: 1,
      del: 1,
      files: 1,
      hunks: 1,
      label: "+1 \u22121 \u00B7 1 file \u00B7 1 hunk",
    });

    // A git-header diff still splits on diff --git and keeps its headers.
    const git = [
      "diff --git a/f b/f",
      "--- a/f",
      "+++ b/f",
      "@@ -1,2 +1,2 @@",
      " keep",
      "--- old comment",
      "+++ new comment",
    ].join("\n");
    const [sec] = diffFileSections(git);
    assert.equal(sec.path, "f");
    assert.equal(sec.add, 1);
    assert.equal(sec.del, 1);
    assert.equal(sec.hunks, 1);
  });

  test("app.js hands showDiffPreview into toolCards and never auto-opens (#1164)", () => {
    // Source pins, because app.js cannot run without a socket (the #736
    // style behavioural coverage lives in the card suite below): the diff
    // gate left app.js, the panel no longer opens from tool_result, and
    // the escaped-blob regression stays impossible — the card extracts
    // through toolOutputText and app.js must never stringify e.output.
    assert.match(
      APP,
      /const \{ showDiffPreview, looksLikeDiff, diffSummary \} = moduleGuard\.loadModule\(\s*"diffPanel\.js",\s*window\.KervanDiffPanel,/,
    );
    assert.match(
      APP,
      /showDiffPreview,\s*\n\s*looksLikeDiff,\s*\n\s*diffSummary,/,
    );
    const toolResultCase = APP.match(
      /case "tool_result": \{[\s\S]*?\n    case "permission_request":/,
    );
    assert.ok(toolResultCase, "tool_result case must exist");
    assert.ok(
      !toolResultCase![0].includes("showDiffPreview("),
      "tool_result must not open the diff panel",
    );
    assert.ok(
      !APP.includes("const outStr = toolOutputText"),
      "the #1160 diff gate moved out of app.js (#1164)",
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
    // #1164: the summary gate moved to diffPanel.js; its stub must keep the
    // vocabulary callable with a fixed no-diff summary.
    const panelStub = guard.loadModule("diffPanel.js", undefined, {});
    assert.equal(panelStub.looksLikeDiff(DIFF), false);
    assert.deepEqual(JSON.parse(JSON.stringify(panelStub.diffSummary(DIFF))), {
      add: 0,
      del: 0,
      files: 1,
      hunks: 0,
      label: "+0 \u22120 \u00B7 1 file \u00B7 0 hunks",
    });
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

    test("hunk-level ---/+++ content lines render as add/del, not headers", () => {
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
        "diff",
        [
          "--- old.txt",
          "+++ new.txt",
          "@@ -1,3 +1,3 @@",
          " keep",
          "--- old comment",
          "+++ new comment",
          " keep2",
        ].join("\n"),
      );
      const doc = dom.window.document;
      assert.equal(doc.querySelectorAll("details.diff-file").length, 1);
      const dels = [...doc.querySelectorAll(".diff-line-del")].map(
        (e) => e.textContent,
      );
      const adds = [...doc.querySelectorAll(".diff-line-add")].map(
        (e) => e.textContent,
      );
      const meta = [...doc.querySelectorAll(".diff-line-meta")].map(
        (e) => e.textContent,
      );
      assert.ok(dels.includes("--- old comment"), dels.join("|"));
      assert.ok(adds.includes("+++ new comment"), adds.join("|"));
      assert.ok(!meta.includes("--- old comment"), meta.join("|"));
      assert.ok(!meta.includes("+++ new comment"), meta.join("|"));
      assert.ok(meta.includes("--- old.txt"), meta.join("|"));
      assert.ok(meta.includes("+++ new.txt"), meta.join("|"));
    });
  });

  describe("diff result card: summary + View diff button (#1164)", () => {
    // The real toolCards bundle in jsdom, with a recording showDiffPreview —
    // production code, not a re-implementation.
    function makeCards(showDiffPreview?: unknown, withDiffDeps = true) {
      const dom = new JSDOM('<div class="msg-body"></div>', {
        runScripts: "outside-only",
        url: "https://example.invalid/",
      });
      dom.window.eval(DIFF_PANEL);
      dom.window.eval(TOOL_CARDS);
      const diffPanel = (
        dom.window as unknown as {
          KervanDiffPanel: {
            create: (d: Record<string, unknown>) => {
              looksLikeDiff: (t: unknown) => boolean;
              diffSummary: (t: string) => {
                add: number;
                del: number;
                files: number;
                hunks: number;
                label: string;
              };
            };
          };
        }
      ).KervanDiffPanel.create({
        $: (id: string) => dom.window.document.getElementById(id),
      });
      const win = dom.window as unknown as {
        KervanToolCards: {
          create: (d: Record<string, unknown>) => {
            addToolCall: (
              n: string,
              i: unknown,
              id: string,
              t: unknown,
            ) => void;
            addToolResult: (
              id: string,
              o: unknown,
              e?: boolean,
              t?: unknown,
            ) => void;
            toolOutputText: (n: string, o: unknown) => string;
          };
        };
      };
      const tab: any = {
        state: { pendingTools: new Map(), _currentTextEl: null },
      };
      const deps: Record<string, unknown> = {
        getActiveTab: () => tab,
        ensureAssistantMessageFor: () =>
          dom.window.document.querySelector(".msg-body"),
        beginStick: () => null,
        endStick: () => {},
        esc: (v: unknown) => String(v ?? ""),
        showImageModal: () => {},
        showDiffPreview,
        $: (id: string) => dom.window.document.getElementById(id),
      };
      if (withDiffDeps) {
        deps.looksLikeDiff = diffPanel.looksLikeDiff;
        deps.diffSummary = diffPanel.diffSummary;
      }
      const cards = win.KervanToolCards.create(deps);
      return { dom, tab, cards, diffPanel };
    }

    test("looksLikeDiff / diffSummary are hunk-aware and file-counted", () => {
      const { diffPanel } = makeCards(undefined);
      assert.equal(diffPanel.looksLikeDiff(DIFF), true);
      assert.equal(diffPanel.looksLikeDiff("hello\n"), false);
      assert.equal(diffPanel.looksLikeDiff("@@ deploy @@ done\n"), false);
      assert.equal(diffPanel.looksLikeDiff(""), false);
      assert.equal(diffPanel.looksLikeDiff(null), false);
      assert.equal(diffPanel.looksLikeDiff(42), false);
      assert.deepEqual(
        JSON.parse(JSON.stringify(diffPanel.diffSummary(DIFF))),
        {
          add: 2,
          del: 1,
          files: 2,
          hunks: 2,
          label: "+2 \u22121 \u00B7 2 files \u00B7 2 hunks",
        },
      );
      // `+++`/`---` markers and `++`/`--` content lines inside a hunk never
      // inflate the counts (mirrors the #1160 review #4 rule).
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
      assert.deepEqual(
        JSON.parse(JSON.stringify(diffPanel.diffSummary(tricky))),
        {
          add: 2,
          del: 2,
          files: 1,
          hunks: 1,
          label: "+2 \u22122 \u00B7 1 file \u00B7 1 hunk",
        },
      );
      // Headerless concatenated `diff -u` chunks: the second chunk's
      // ---/+++ markers are file headers, not changes, and each chunk is a
      // file.
      const headerless = [
        "--- a/one",
        "+++ b/one",
        "@@ -1,1 +1,1 @@",
        "-old1",
        "+new1",
        "--- a/two",
        "+++ b/two",
        "@@ -1,1 +1,1 @@",
        "-old2",
        "+new2",
      ].join("\n");
      assert.deepEqual(
        JSON.parse(JSON.stringify(diffPanel.diffSummary(headerless))),
        {
          add: 2,
          del: 2,
          files: 2,
          hunks: 2,
          label: "+2 \u22122 \u00B7 2 files \u00B7 2 hunks",
        },
      );
      // A headerless `git log -p` preamble still counts as one file and its
      // pre-hunk +/- lines never count.
      const preamble = ["commit abc", "+not-in-hunk", DIFF].join("\n");
      assert.equal(diffPanel.diffSummary(preamble).files, 2);
      assert.equal(diffPanel.diffSummary(preamble).add, 2);
    });

    test("a Shell diff result renders summary + button, never the raw dump", () => {
      const seen: Array<[string, string]> = [];
      const { dom, tab, cards } = makeCards((t: string, d: string) => {
        seen.push([t, d]);
      });
      cards.addToolCall("Shell", { command: "git diff" }, "tu-1", tab);
      cards.addToolResult("tu-1", shellOutput, false, tab);
      const bodyEl = dom.window.document.querySelector(".tool-body")!;
      // No raw diff anywhere in the card: not the headers, not the hunks.
      assert.ok(
        !bodyEl.textContent!.includes("diff --git"),
        bodyEl.textContent,
      );
      assert.ok(!bodyEl.textContent!.includes("@@ -1,3"), bodyEl.textContent);
      assert.ok(
        bodyEl.textContent!.includes(
          "Diff: +2 \u22121 \u00B7 2 files \u00B7 2 hunks",
        ),
        bodyEl.textContent,
      );
      const btn = bodyEl.querySelector("button.tool-diff-btn")!;
      assert.equal(btn.textContent, "View diff");
      assert.equal(
        btn.getAttribute("aria-label"),
        "View diff: +2 \u22121 \u00B7 2 files \u00B7 2 hunks",
      );
      // Nothing opened the panel on its own.
      assert.deepEqual(seen, []);
      // The click opens it with the raw, unmodified diff text.
      (btn as HTMLElement).click();
      assert.deepEqual(seen, [["\u{1F4C4} Tool Diff: Shell", DIFF + "\n"]]);
    });

    test("a non-diff Shell result (and an errored diff) keep the verbatim dump", () => {
      const { dom, tab, cards } = makeCards(() => {
        throw new Error("must not open");
      });
      cards.addToolCall("Shell", { command: "echo hi" }, "tu-2", tab);
      cards.addToolResult(
        "tu-2",
        { stdout: "hello\n", stderr: "", exit_code: 0, output: "hello\n" },
        false,
        tab,
      );
      let bodyEl = dom.window.document.querySelector(".tool-body")!;
      assert.ok(bodyEl.textContent!.includes("hello"), bodyEl.textContent);
      assert.equal(bodyEl.querySelector("button.tool-diff-btn"), null);

      cards.addToolCall("Shell", { command: "git diff" }, "tu-3", tab);
      cards.addToolResult("tu-3", shellOutput, true, tab);
      bodyEl = dom.window.document.querySelectorAll(".tool-body")[1];
      assert.ok(bodyEl.textContent!.includes("diff --git"), bodyEl.textContent);
      assert.ok(bodyEl.textContent!.startsWith("\u2717"), bodyEl.textContent);
      assert.equal(bodyEl.querySelector("button.tool-diff-btn"), null);
    });

    test("panel sections and card summary agree on headerless chunks", () => {
      const twoChunks = [
        "--- a/one",
        "+++ b/one",
        "@@ -1,1 +1,1 @@",
        "-old1",
        "+new1",
        "--- a/two",
        "+++ b/two",
        "@@ -1,1 +1,1 @@",
        "-old2",
        "+new2",
      ].join("\n");
      const secs = lift(DIFF_PANEL, "diffFileSections")(twoChunks);
      // Two per-file sections, each named from its own +++ line...
      assert.equal(secs.length, 2);
      assert.deepEqual(
        secs.map((sec: { path: string }) => sec.path),
        ["one", "two"],
      );
      // ...and the section sums ARE the card summary (no marker miscount).
      const sum = liftWithDeps(DIFF_PANEL, "diffSummary", ["diffFileSections"])(
        twoChunks,
      );
      assert.equal(
        secs.reduce((n: number, sec: { add: number }) => n + sec.add, 0),
        sum.add,
      );
      assert.equal(
        secs.reduce((n: number, sec: { del: number }) => n + sec.del, 0),
        sum.del,
      );
      assert.equal(
        secs.reduce((n: number, sec: { hunks: number }) => n + sec.hunks, 0),
        sum.hunks,
      );
      assert.equal(secs.length, sum.files);
      // A chunk with no hunk still splits — the boundary rule does not
      // require an open hunk.
      const noHunk = [
        "--- a/one",
        "+++ b/one",
        "--- a/two",
        "+++ b/two",
        "@@ -1,1 +1,1 @@",
        "+new2",
      ].join("\n");
      const secs2 = lift(DIFF_PANEL, "diffFileSections")(noHunk);
      assert.equal(secs2.length, 2);
      assert.deepEqual(
        secs2.map((sec: { path: string }) => sec.path),
        ["one", "two"],
      );
    });

    test("a missing showDiffPreview dep degrades to a harmless button", () => {
      // create() without the dep (the tabState/half-deploy shapes): the
      // button still renders; clicking is a no-op, never a throw.
      const { dom, tab, cards } = makeCards(undefined);
      cards.addToolCall("Shell", { command: "git diff" }, "tu-4", tab);
      cards.addToolResult("tu-4", shellOutput, false, tab);
      const btn = dom.window.document.querySelector(
        "button.tool-diff-btn",
      ) as HTMLElement;
      assert.ok(btn, "button renders without the dep");
      btn.click(); // must not throw
    });

    test("a create() without the diff deps keeps the verbatim dump", () => {
      const { dom, tab, cards } = makeCards(undefined, false);
      cards.addToolCall("Shell", { command: "git diff" }, "tu-no-deps", tab);
      cards.addToolResult("tu-no-deps", shellOutput, false, tab);
      const bodyEl = dom.window.document.querySelector(".tool-body")!;
      assert.ok(bodyEl.textContent!.includes("diff --git"), bodyEl.textContent);
      assert.ok(bodyEl.textContent!.startsWith("\u2713"), bodyEl.textContent);
      assert.equal(bodyEl.querySelector("button.tool-diff-btn"), null);
    });

    test("a background tab's diff result renders its own summary card", () => {
      const dom = new JSDOM('<div id="active"></div><div id="bg"></div>', {
        runScripts: "outside-only",
        url: "https://example.invalid/",
      });
      dom.window.eval(DIFF_PANEL);
      dom.window.eval(TOOL_CARDS);
      const win = dom.window as unknown as {
        KervanDiffPanel: {
          create: (d: Record<string, unknown>) => {
            looksLikeDiff: (t: unknown) => boolean;
            diffSummary: (t: string) => { label: string };
          };
        };
        KervanToolCards: {
          create: (d: Record<string, unknown>) => {
            addToolCall: (
              n: string,
              i: unknown,
              id: string,
              t: unknown,
            ) => void;
            addToolResult: (
              id: string,
              o: unknown,
              e?: boolean,
              t?: unknown,
            ) => void;
          };
        };
      };
      const diffPanel = win.KervanDiffPanel.create({ $: () => null });
      const seen: Array<[string, string]> = [];
      const makeTab = (elId: string) => ({
        el: dom.window.document.getElementById(elId)!,
        state: { pendingTools: new Map(), _currentTextEl: null },
      });
      const activeTab = makeTab("active");
      const bgTab = makeTab("bg");
      const cards = win.KervanToolCards.create({
        getActiveTab: () => activeTab,
        ensureAssistantMessageFor: (tab: { el: Element }) => tab.el,
        beginStick: () => null,
        endStick: () => {},
        esc: (v: unknown) => String(v ?? ""),
        showImageModal: () => {},
        showDiffPreview: (t: string, d: string) => seen.push([t, d]),
        looksLikeDiff: diffPanel.looksLikeDiff,
        diffSummary: diffPanel.diffSummary,
        $: () => null,
      });
      cards.addToolCall("Shell", { command: "git diff" }, "tu-bg", bgTab);
      cards.addToolResult("tu-bg", shellOutput, false, bgTab);
      assert.equal(
        activeTab.el.querySelector("details.tool-call"),
        null,
        "the card never lands in the active tab",
      );
      assert.ok(bgTab.el.querySelector("details.tool-call"));
      const bodyEl = bgTab.el.querySelector(".tool-body")!;
      assert.ok(
        bodyEl.textContent!.includes(
          "Diff: +2 \u22121 \u00B7 2 files \u00B7 2 hunks",
        ),
        bodyEl.textContent,
      );
      assert.equal(bodyEl.textContent!.includes("diff --git"), false);
      const btn = bodyEl.querySelector("button.tool-diff-btn") as HTMLElement;
      assert.ok(btn);
      assert.deepEqual(seen, []);
      btn.click();
      assert.deepEqual(seen, [["\u{1F4C4} Tool Diff: Shell", DIFF + "\n"]]);
    });
  });
});
