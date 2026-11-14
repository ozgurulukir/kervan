// SmartUI client-side export tests (#316). Statically imports the browser
// IIFE public/smartui.js (see smartuiTestSetup.ts for the stub ordering) and
// pins the pure serializers published on window.SmartUI:
//   • toCsv      — RFC-4180 quoting (embedded quotes doubled, fields with a
//                  quote/comma/newline wrapped), header row first, dot
//                  decimals, tone cells flattened to their text, and the
//                  formula-injection guard (=, +, -, @, TAB, CR get a
//                  leading apostrophe so a hostile cell cannot run on open).
//   • toMarkdown — GFM table: pipes escaped, newlines folded so a cell can
//                  never break out of the table, rows padded to the column
//                  count.
//   • teleExportRows — the teleRow model → export rows, fed from the same
//                  array the panel draws (no DOM scraping).
//   • downloadText   — Blob → object URL → synthetic <a download> click →
//                  revoke, exercised against stub document/URL globals so
//                  the browser path is covered without a browser.
// The final test is a source guard: the affordance must be wired into the
// table wrap and the telemetry head, must read the telemetry render model,
// and must never build markup with innerHTML.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");

interface ExportApi {
  toCsv: (columns: unknown, rows: unknown) => string;
  toMarkdown: (columns: unknown, rows: unknown) => string;
  downloadText: (filename: string, mime: string, text: string) => void;
  exportFilename: (panel: string, format: string) => string;
  teleExportRows: (evs: unknown) => string[][];
  teleExportColumns: { label: string }[];
  teleRow: (ev: unknown) => unknown;
}

function loadSmartUi(): ExportApi {
  const api = stubWindow.SmartUI as ExportApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

test("toCsv quotes per RFC 4180 (quotes doubled, commas/newlines wrapped)", () => {
  const ui = loadSmartUi();
  const cols = [{ label: "a" }, { label: "b" }];
  // Embedded quotes double and the field still wraps only when it needs to.
  assert.equal(
    ui.toCsv(cols, [['he said "hi"', "plain"]]),
    'a,b\n"he said ""hi""",plain',
  );
  // A comma wraps the field…
  assert.equal(ui.toCsv(cols, [["a,b", "c"]]), 'a,b\n"a,b",c');
  // …so does a newline (the cell would otherwise split the record)…
  assert.equal(ui.toCsv(cols, [["a\nb", "c"]]), 'a,b\n"a\nb",c');
  // …and quoting plus doubling compose in one field.
  assert.equal(ui.toCsv(cols, [['a,"b"', "c"]]), 'a,b\n"a,""b""",c');
  // Header labels go through the same escaping.
  assert.equal(
    ui.toCsv([{ label: "with, comma" }, { label: 'with "quote"' }], []),
    '"with, comma","with ""quote"""',
  );
});

test("toCsv leads with the header row and flattens tone cells", () => {
  const ui = loadSmartUi();
  const cols = [{ label: "PR" }, { label: "Konu" }, { label: "Durum" }];
  const rows = [
    [
      "#163",
      "Test altyapısı refactor",
      { text: "APPROVE_WITH_NITS", tone: "ok" },
    ],
    ["#167", { text: "Metrics aggregation", tone: null }, "APPROVE"],
  ];
  assert.equal(
    ui.toCsv(cols, rows),
    "PR,Konu,Durum\n" +
      "#163,Test altyapısı refactor,APPROVE_WITH_NITS\n" +
      "#167,Metrics aggregation,APPROVE",
  );
  // A tone cell exports its text, never "[object Object]" — and a missing
  // text (or a null cell) is an empty field, not the word "null".
  assert.equal(ui.toCsv([{ label: "v" }], [[{ tone: "error" }]]), "v\n");
  assert.equal(ui.toCsv([{ label: "v" }], [[null]]), "v\n");
});

test("toCsv with no rows emits the header only; no columns emits nothing", () => {
  const ui = loadSmartUi();
  assert.equal(ui.toCsv([{ label: "Tokens" }], []), "Tokens");
  assert.equal(ui.toCsv([], []), "");
  assert.equal(ui.toCsv(undefined, undefined), "");
  // Undeclared columns still export the raw rows (no silent drop).
  assert.equal(ui.toCsv([], [["1", "2"]]), "1,2");
});

test("toCsv guards spreadsheet formula injection", () => {
  const ui = loadSmartUi();
  // A cell a spreadsheet would evaluate gets a leading apostrophe…
  assert.equal(ui.toCsv([{ label: "v" }], [["=SUM(A1)"]]), "v\n'=SUM(A1)");
  assert.equal(ui.toCsv([{ label: "v" }], [["+1+1"]]), "v\n'+1+1");
  assert.equal(ui.toCsv([{ label: "v" }], [["-5"]]), "v\n'-5");
  assert.equal(ui.toCsv([{ label: "v" }], [["@import"]]), "v\n'@import");
  // …and the guard composes with the RFC-4180 wrapping.
  assert.equal(ui.toCsv([{ label: "v" }], [["=a,b"]]), 'v\n"\'=a,b"');
  // Ordinary cells are untouched.
  assert.equal(ui.toCsv([{ label: "v" }], [["5"]]), "v\n5");
});

test("toMarkdown escapes pipes, folds newlines and pads rows", () => {
  const ui = loadSmartUi();
  const cols = [{ label: "Agent" }, { label: "Note" }];
  assert.equal(
    ui.toMarkdown(cols, [["a|b", "line1\nline2"]]),
    "| Agent | Note |\n| --- | --- |\n| a\\|b | line1 line2 |",
  );
  // Short rows pad to the column count so the table always renders.
  assert.equal(
    ui.toMarkdown(cols, [["only"]]),
    "| Agent | Note |\n| --- | --- |\n| only |  |",
  );
  // Header only when there are no rows; nothing at all without columns.
  assert.equal(ui.toMarkdown(cols, []), "| Agent | Note |\n| --- | --- |");
  assert.equal(ui.toMarkdown([], [["x"]]), "");
});

test("teleExportRows maps the teleRow model, not the DOM", () => {
  const ui = loadSmartUi();
  const evs = [
    {
      ts: "2026-10-16T10:00:00Z",
      kind: "task.completed",
      agent: "team-rollup",
      extras: {
        rollup: true,
        tokens_total: 900,
        cost_usd: 0.9,
        duration_ms: 5000,
        agents: 2,
        agents_detail: [{ agent: "a1", tokens: 400 }],
      },
    },
    {
      ts: "2026-10-16T10:00:01Z",
      kind: "task.completed",
      agent: "fixer-316",
      extras: {
        tokens_in: 10,
        tokens_out: 5,
        cost_usd: 0.0234,
        duration_ms: 1234,
        turns: 3,
        model: "claude",
      },
    },
    {
      ts: "2026-10-16T10:00:02Z",
      kind: "fixture.run.end",
      extras: {
        reason: "fixture 'fix-42' run abc",
        tokens_used: 500,
        cost_usd: 0.5,
        duration_ms: 2000,
        ok: false,
        summary: "governance skip",
      },
    },
    { ts: "2026-10-16T10:00:03Z", kind: "mailbox.delivered" }, // not a run
  ];
  // Same pipeline the panel uses: events → teleRow → filter(Boolean).
  const modeled = evs.map((e) => ui.teleRow(e)).filter(Boolean);
  assert.equal(modeled.length, 3, "non-usage kinds never reach the export");

  const rows = ui.teleExportRows(modeled);
  assert.equal(rows.length, 3);
  const cols = ui.teleExportColumns.map((c) => c.label);
  assert.equal(cols[0], "Time");
  assert.equal(
    cols.length,
    rows[0].length,
    "every row matches the column model",
  );

  // Rollup, standalone agent and fixture keep their own kind + numbers.
  assert.deepEqual(rows[0].slice(0, 7), [
    "2026-10-16T10:00:00Z",
    "team-rollup",
    "rollup",
    "ok",
    "900",
    "0.9000",
    "5000",
  ]);
  assert.equal(rows[1][2], "agent");
  assert.equal(rows[1][4], "15");
  assert.equal(rows[1][7], "3");
  assert.equal(rows[1][8], "claude");
  assert.equal(rows[2][1], "fix-42");
  assert.equal(rows[2][2], "fixture");
  assert.equal(rows[2][3], "failed");
  assert.equal(rows[2][10], "governance skip");

  // A model row the emitter never filled stays an empty cell (no fake 0).
  const bare = ui.teleExportRows([
    ui.teleRow({ ts: "t", kind: "task.completed", agent: "a" }),
  ]);
  assert.equal(bare[0][5], "");
  assert.equal(bare[0][6], "");
  assert.deepEqual(ui.teleExportRows([]), []);
  assert.deepEqual(ui.teleExportRows(null), []);

  // End to end: the export is a well-formed CSV of the same model.
  const csv = ui.toCsv(ui.teleExportColumns, rows);
  const lines = csv.split("\n");
  assert.equal(lines.length, 4, "header + one line per run");
  assert.ok(lines[0].startsWith("Time,Agent,Kind,Status,Tokens,Cost USD"));
  assert.ok(lines[1].startsWith("2026-10-16T10:00:00Z,team-rollup,rollup"));
});

test("downloadText wires Blob → object URL → <a download> click → revoke", async () => {
  const ui = loadSmartUi();
  interface Anchor {
    href: string;
    download: string;
    rel: string;
    style: Record<string, unknown>;
    parentNode: unknown;
    click: () => void;
  }
  const clicked: Anchor[] = [];
  const appended: Anchor[] = [];
  const fakeDoc = {
    createElement: () => {
      const a: Anchor = {
        href: "",
        download: "",
        rel: "",
        style: {},
        parentNode: null,
        click() {
          clicked.push(a);
        },
      };
      return a;
    },
    body: {
      appendChild(c: Anchor) {
        appended.push(c);
        c.parentNode = this;
        return c;
      },
      removeChild(c: Anchor) {
        c.parentNode = null;
        return c;
      },
    },
  };
  const blobs: Blob[] = [];
  const revoked: string[] = [];
  const globals = globalThis as unknown as { document?: unknown };
  const realDoc = globals.document;
  const realCreate = URL.createObjectURL;
  const realRevoke = URL.revokeObjectURL;
  globals.document = fakeDoc;
  (URL as unknown as Record<string, unknown>).createObjectURL = (b: Blob) => {
    blobs.push(b);
    return "blob:kervan-test/1";
  };
  (URL as unknown as Record<string, unknown>).revokeObjectURL = (u: string) => {
    revoked.push(u);
  };
  try {
    ui.downloadText(
      "kervan-telemetry-2026-10-16.csv",
      "text/csv;charset=utf-8",
      "a,b\n1,2",
    );
    // The revoke is deferred a tick on purpose (same-task revoke cancels
    // the download on some browsers), so give it a chance to run.
    await new Promise((r) => setTimeout(r, 5));
  } finally {
    globals.document = realDoc;
    URL.createObjectURL = realCreate;
    URL.revokeObjectURL = realRevoke;
  }

  assert.equal(blobs.length, 1, "the text is packed into one Blob");
  assert.equal(blobs[0].type, "text/csv;charset=utf-8");
  assert.equal(await blobs[0].text(), "a,b\n1,2");
  assert.equal(appended.length, 1, "the anchor is attached before the click");
  assert.equal(clicked.length, 1, "the synthetic anchor is clicked once");
  assert.equal(clicked[0].href, "blob:kervan-test/1");
  assert.equal(clicked[0].download, "kervan-telemetry-2026-10-16.csv");
  assert.equal(clicked[0].rel, "noopener");
  assert.equal(
    clicked[0].parentNode,
    null,
    "the anchor is detached afterwards",
  );
  assert.deepEqual(
    revoked,
    ["blob:kervan-test/1"],
    "the object URL is revoked",
  );

  // Filenames follow kervan-<panel>-<YYYY-MM-DD>.<ext>.
  assert.match(
    ui.exportFilename("telemetry", "csv"),
    /^kervan-telemetry-\d{4}-\d{2}-\d{2}\.csv$/,
  );
  assert.match(
    ui.exportFilename("table", "md"),
    /^kervan-table-\d{4}-\d{2}-\d{2}\.md$/,
  );
});

test("export affordance is wired into the table wrap and the telemetry head", async () => {
  const [js, css] = await Promise.all([
    readFile(join(PUB, "smartui.js"), "utf8"),
    readFile(join(PUB, "style.css"), "utf8"),
  ]);
  // C.table: the bar rides inside the wrap, ahead of the <table> itself.
  assert.ok(
    /const wrap = el\("div", "sui-table-wrap"\)[\s\S]{0,2000}?wrap\.appendChild\(\s*exportBar\("table"/.test(
      js,
    ),
    "the table export bar must live in sui-table-wrap",
  );
  // telemetry: the bar sits in the feed head, right after the run chip.
  assert.ok(
    /head\.appendChild\(chip\);[\s\S]{0,300}?head\.appendChild\(\s*exportBar\("telemetry"/.test(
      js,
    ),
    "the telemetry export bar must sit next to the run chip",
  );
  // Telemetry rows come from the render model (map(teleRow).filter(Boolean)),
  // never from scraping rendered nodes.
  assert.ok(
    /\.map\(teleRow\)\s*\.filter\(Boolean\);\s*\/\/[\s\S]{0,300}?exportState\.rows = teleExportRows\(evs\);/.test(
      js,
    ),
    "the telemetry export must be fed by the teleRow model",
  );
  assert.ok(
    !/exportBar\("telemetry"[\s\S]{0,200}?querySelector/.test(js),
    "no DOM scraping for the telemetry export",
  );
  // Security: the export section builds every node with textContent.
  const section = js.slice(
    js.indexOf("── export: client-side CSV"),
    js.indexOf("// flat {root, elements} spec"),
  );
  assert.ok(section.length > 500, "the export section must be locatable");
  assert.ok(
    /\bquerySelector|innerHTML|insertAdjacentHTML|outerHTML/.test(section) ===
      false,
    "the export affordance must never touch innerHTML",
  );
  assert.ok(
    /el\("button", "sui-export-btn", label\)/.test(section),
    "buttons are text-only",
  );
  assert.ok(css.includes(".sui-export-btn"), "the buttons need styles");
});
