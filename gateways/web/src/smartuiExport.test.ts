// SmartUI client-side export tests (#316). Statically imports the browser
// IIFE public/smartui.js (see smartuiTestSetup.ts for the stub ordering) and
// pins what the export actually is:
//   • toCsv / csvText — RFC-4180 quoting (embedded quotes doubled, fields
//                  with a quote/comma/newline wrapped), header row first,
//                  dot decimals, tone cells flattened to their text, the
//                  formula-injection guard (=, +, -, @, TAB, CR get a
//                  leading apostrophe), and the UTF-8 BOM that makes Excel
//                  read the panel's unicode labels as UTF-8 (toCsv stays
//                  BOM-free; csvText is the file text).
//   • toMarkdown — GFM table: pipes escaped, newlines folded so a cell can
//                  never break out of the table, rows padded to the column
//                  count.
//   • teleExportRows — the panel's DRAWN row list (teleGroup descriptors +
//                  the fixture group), so rollup headers, their synthesised
//                  agents_detail children, standalone lines and fixtures
//                  land in the file in the order and with the numbers the
//                  operator sees, plus a marker row when the DOM cap hid
//                  rows. The reviewer's blocking finding was that the export
//                  was fed from the raw event array: per-agent rows were
//                  missing and duplicate lines exported the wrong numbers.
//   • exportFormats — the opt-in gate. No `"export": true` → no button, so
//                  every spec written before the feature renders identically.
//                  Pinned twice: as a pure predicate and by rendering a real
//                  table spec into a fake DOM and counting buttons.
//   • copyText / downloadText — MD copies to the clipboard with a download
//                  fallback; CSV writes BOM + body through Blob → object URL
//                  → synthetic <a download> click → revoke.
// The final test is a source guard: the affordance must be wired into the
// table wrap and the telemetry head behind the gate, must read the telemetry
// render model, and must never build markup with innerHTML.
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
  csvText: (columns: unknown, rows: unknown) => string;
  toMarkdown: (columns: unknown, rows: unknown) => string;
  copyText: (text: string, fallback?: () => void) => unknown;
  exportFormats: (node: unknown) => string[];
  downloadText: (filename: string, mime: string, text: string) => void;
  exportFilename: (panel: string, format: string) => string;
  teleExportRow: (row: unknown) => string[];
  teleExportRows: (evs: unknown, cap?: number) => string[][];
  teleExportColumns: { label: string }[];
  teleRow: (ev: unknown) => unknown;
  render: (container: unknown) => void;
}

function loadSmartUi(): ExportApi {
  const api = stubWindow.SmartUI as ExportApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

/** Events → teleRow model, exactly like the panel's render(). */
function model(ui: ExportApi, evs: unknown[]): unknown[] {
  return evs.map((e) => ui.teleRow(e)).filter(Boolean);
}

// ── fake DOM ───────────────────────────────────────────────────
// Enough of the browser to render a spec through SmartUI.render() and to
// click the buttons it built: no jsdom dependency, and `el()` only ever
// needs createElement / createTextNode / appendChild / addEventListener.
interface FakeEl {
  tagName: string;
  className: string;
  textContent: string;
  style: Record<string, unknown>;
  children: FakeEl[];
  listeners: Record<string, ((ev?: unknown) => void)[]>;
  parentNode: FakeEl | null;
  appendChild: (c: FakeEl) => FakeEl;
  removeChild: (c: FakeEl) => FakeEl;
  addEventListener: (t: string, fn: (ev?: unknown) => void) => void;
  fire: (t: string, ev?: unknown) => void;
  click: () => void;
}

function fakeDocument() {
  const make = (tagName: string): FakeEl => {
    const n: FakeEl = {
      tagName,
      className: "",
      textContent: "",
      style: {},
      children: [],
      listeners: {},
      parentNode: null,
      appendChild(c: FakeEl) {
        n.children.push(c);
        c.parentNode = n;
        return c;
      },
      removeChild(c: FakeEl) {
        n.children = n.children.filter((x) => x !== c);
        c.parentNode = null;
        return c;
      },
      addEventListener(t: string, fn: (ev?: unknown) => void) {
        (n.listeners[t] = n.listeners[t] || []).push(fn);
      },
      fire(t: string, ev?: unknown) {
        (n.listeners[t] || []).forEach((fn) => fn(ev));
      },
      click() {
        (n.listeners["click"] || []).forEach((fn) => fn());
      },
    };
    return n;
  };
  return {
    createElement: make,
    createTextNode: (t: unknown) => {
      const n = make("#text");
      n.textContent = String(t == null ? "" : t);
      return n;
    },
    body: make("body"),
  };
}

/** Render one spec through the real entry point into a fake DOM. */
function renderSpecToTree(spec: unknown): FakeEl {
  const ui = loadSmartUi();
  const globals = globalThis as unknown as { document?: unknown };
  const realDoc = globals.document;
  globals.document = fakeDocument();
  try {
    const pre: {
      dataset: Record<string, string>;
      rendered: FakeEl | null;
      replaceWith: (n: FakeEl) => void;
    } = {
      dataset: {},
      rendered: null,
      replaceWith(n: FakeEl) {
        pre.rendered = n;
      },
    };
    const code = {
      textContent: JSON.stringify(spec),
      parentElement: pre,
    };
    ui.render({ querySelectorAll: () => [code] });
    assert.ok(pre.rendered, "the spec must render into a node");
    return pre.rendered;
  } finally {
    globals.document = realDoc;
  }
}

function collect(node: FakeEl, out: FakeEl[] = []): FakeEl[] {
  out.push(node);
  (node.children || []).forEach((c) => collect(c, out));
  return out;
}

function classes(node: FakeEl): string[] {
  return collect(node)
    .map((n) => n.className)
    .join(" ")
    .split(/\s+/)
    .filter(Boolean);
}

// ── serializers ────────────────────────────────────────────────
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

test("csvText prepends the UTF-8 BOM; toCsv stays BOM-free", () => {
  const ui = loadSmartUi();
  const cols = [{ label: "Durum" }, { label: "Not" }];
  const rows = [["yeşil", "Test altyapısı"]];
  const csv = ui.csvText(cols, rows);
  // The mark is the first character of the file, once.
  assert.equal(csv.charCodeAt(0), 0xfeff, "the file must start with U+FEFF");
  assert.equal(csv.slice(1), ui.toCsv(cols, rows));
  assert.equal(csv.indexOf("\uFEFF", 1), -1, "exactly one BOM");
  // The pure serializer is untouched, so it stays composable.
  assert.notEqual(ui.toCsv(cols, rows).charCodeAt(0), 0xfeff);
  // An empty view still produces a valid file: BOM + header row.
  assert.equal(ui.csvText([{ label: "Tokens" }], []), "\uFEFFTokens");
  assert.equal(ui.csvText([], []), "\uFEFF");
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

// ── telemetry: the export mirrors the panel ────────────────────
test("teleExportRows counts a fixture run once — legacy rollup or not", () => {
  const ui = loadSmartUi();
  // The export re-groups through the same teleGroup path the panel draws, so
  // the fixture fold has to hold here too: one spend line per run, Kind
  // "fixture", and no wrapper-team rollup header inventing a second team.
  const runId = "inbox-duty:1760000000:3";
  const runEnd = {
    ts: "2026-10-16T10:00:02Z",
    kind: "fixture.run.end",
    extras: {
      reason: `fixture 'inbox-duty' run ${runId}`,
      tokens_used: 420,
      cost_usd: 0.0073,
      duration_ms: 2000,
      ok: true,
    },
  };
  const agent = {
    ts: "2026-10-16T10:00:01Z",
    kind: "task.completed",
    agent: runId,
    extras: { tokens: 420, cost_usd: 0.0073, duration_ms: 2000 },
  };
  const wrapperRollup = {
    ts: "2026-10-16T10:00:01Z",
    kind: "task.completed",
    agent: "team-rollup",
    extras: {
      rollup: true,
      tokens_total: 420,
      cost_usd: 0.0073,
      duration_ms: 2000,
      agents: 1,
      agents_detail: [{ agent: runId, tokens: 420, cost_usd: 0.0073 }],
    },
  };

  for (const evs of [
    [agent, runEnd],
    [agent, wrapperRollup, runEnd],
  ]) {
    const rows = ui.teleExportRows(model(ui, evs));
    const kinds = rows.map((r) => r[2]);
    assert.deepEqual(kinds, ["fixture"], JSON.stringify(evs, null, 1));
    assert.equal(rows[0][5], "0.0073", "the run's spend appears exactly once");
  }
});

test("teleExportRows exports the drawn row list: rollup, children, fixtures", () => {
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
  const rows = ui.teleExportRows(model(ui, evs));
  const cols = ui.teleExportColumns.map((c) => c.label);
  assert.equal(cols[0], "Time");
  assert.equal(
    cols.length,
    rows[0].length,
    "every row matches the column model",
  );

  // Panel order: the rollup header, its agents_detail child, the standalone
  // line, then the fixture spend group (which the panel draws below them).
  assert.deepEqual(
    rows.map((r) => [r[1], r[2]]),
    [
      ["team-rollup", "rollup"],
      ["a1", "agent"], // synthesised child — was missing before the fix
      ["fixer-316", "agent"],
      ["fix-42", "fixture"],
    ],
  );

  // Rollup, detail child, standalone agent and fixture keep their numbers.
  assert.deepEqual(rows[0].slice(0, 7), [
    "2026-10-16T10:00:00Z",
    "team-rollup",
    "rollup",
    "ok",
    "900",
    "0.9000",
    "5000",
  ]);
  assert.equal(rows[1][4], "400", "the child exports the detail's tokens");
  assert.equal(rows[2][4], "15");
  assert.equal(rows[2][7], "3");
  assert.equal(rows[2][8], "claude");
  assert.equal(rows[3][3], "failed");
  assert.equal(rows[3][10], "governance skip");

  // End to end: a well-formed CSV of the same rows, BOM-first.
  const csv = ui.csvText(ui.teleExportColumns, rows);
  const lines = csv.split("\n");
  assert.equal(lines.length, 5, "header + one line per drawn row");
  assert.ok(
    lines[0].startsWith("\uFEFFTime,Agent,Kind,Status,Tokens,Cost USD"),
  );
  assert.ok(lines[1].startsWith("2026-10-16T10:00:00Z,team-rollup,rollup"));
  assert.ok(lines[2].startsWith(",a1,agent"), "the child line is in the file");
});

test("agents_detail children reach the export with no standalone events", () => {
  const ui = loadSmartUi();
  // The reviewer's repro: a rollup with children and nothing else in the
  // window. The panel draws 900 / 400 / 500; the file must too.
  const evs = [
    {
      ts: "T2",
      kind: "task.completed",
      agent: "team-rollup",
      extras: {
        rollup: true,
        tokens_total: 900,
        agents_detail: [
          { agent: "a1", tokens: 400, cost_usd: 0.4 },
          { agent: "a2", tokens: 500, cost_usd: 0.5 },
        ],
      },
    },
  ];
  const rows = ui.teleExportRows(model(ui, evs));
  assert.deepEqual(
    rows.map((r) => [r[1], r[2], r[4], r[5]]),
    [
      ["team-rollup", "rollup", "900", ""],
      ["a1", "agent", "400", "0.4000"],
      ["a2", "agent", "500", "0.5000"],
    ],
  );
});

test("a duplicate standalone line exports the detail's numbers, once", () => {
  const ui = loadSmartUi();
  // Newest first: rollup T1 (a1 = 999 in its detail), then the standalone
  // a1 line (200 + 200) the panel skips as a duplicate. The file copies the
  // detail row the panel shows — it used to write the standalone numbers.
  const evs = [
    {
      ts: "T2",
      kind: "task.completed",
      agent: "team-rollup",
      extras: {
        rollup: true,
        tokens_total: 900,
        agents_detail: [{ agent: "a1", tokens: 999 }],
      },
    },
    {
      ts: "T1",
      kind: "task.completed",
      agent: "a1",
      extras: { tokens_in: 200, tokens_out: 200 },
    },
  ];
  const rows = ui.teleExportRows(model(ui, evs));
  assert.equal(rows.length, 2, "the duplicate line is exported once");
  assert.deepEqual([rows[1][1], rows[1][4]], ["a1", "999"]);
});

test("Status uses the renderer's failure predicate, not r.failed alone", () => {
  const ui = loadSmartUi();
  const evs = [
    // Rollup that renders a "failed" badge: success === false.
    {
      ts: "T1",
      kind: "task.completed",
      agent: "team-rollup",
      extras: { rollup: true, tokens_total: 10, success: false },
    },
    // Rollup that does not.
    {
      ts: "T0",
      kind: "task.completed",
      agent: "team-rollup",
      extras: { rollup: true, tokens_total: 20, success: true },
    },
    // Agent line failing on ok:false, and one that is fine.
    {
      ts: "T-1",
      kind: "task.completed",
      agent: "bad",
      extras: { tokens_in: 1, tokens_out: 1, ok: false },
    },
    {
      ts: "T-2",
      kind: "task.completed",
      agent: "good",
      extras: { tokens_in: 1, tokens_out: 1 },
    },
  ];
  const rows = ui.teleExportRows(model(ui, evs));
  assert.deepEqual(
    rows.map((r) => [r[1], r[3]]),
    [
      ["team-rollup", "failed"], // the panel shows a failed badge here
      ["team-rollup", "ok"],
      ["bad", "failed"],
      ["good", "ok"],
    ],
  );
});

test("the DOM cap never truncates the export — it appends a marker row", () => {
  const ui = loadSmartUi();
  const evs = Array.from({ length: 5 }, (_, i) => ({
    ts: "T" + i,
    kind: "task.completed",
    agent: "a" + i,
    extras: { tokens_in: 1, tokens_out: 1 },
  }));
  const capped = ui.teleExportRows(model(ui, evs), 2);
  assert.equal(capped.length, 6, "5 rows + the marker");
  assert.deepEqual(
    capped.slice(0, 5).map((r) => r[1]),
    ["a0", "a1", "a2", "a3", "a4"],
    "every row in the window is exported",
  );
  const marker = capped[5];
  assert.equal(marker[2], "hidden");
  assert.equal(marker[10], "… 3 rows hidden (DOM cap)");
  // Nothing hidden → no marker.
  assert.equal(ui.teleExportRows(model(ui, evs), 5).length, 5);
  assert.ok(
    ui.teleExportRows(model(ui, evs)).every((r) => r[2] !== "hidden"),
    "a window under the default cap needs no marker",
  );
});

test("a value the emitter never sent is an empty cell, not a fake zero", () => {
  const ui = loadSmartUi();
  const bare = ui.teleRow({ ts: "t", kind: "task.completed", agent: "a" });
  const row = ui.teleExportRow(bare);
  assert.equal(row[4], "", "no token count → empty Tokens cell");
  assert.equal(row[5], "", "no cost → empty Cost cell");
  assert.equal(row[6], "", "no duration → empty Duration cell");
  assert.equal(row[7], "", "no turns → empty Turns cell");
  // A real zero still exports as 0 (the panel renders that run as 0 too).
  const zero = ui.teleRow({
    ts: "t",
    kind: "task.completed",
    agent: "a",
    extras: { tokens: 0, cost_usd: 0, duration_ms: 0 },
  });
  assert.deepEqual(
    [ui.teleExportRow(zero)[4], ui.teleExportRow(zero)[5]],
    ["0", "0.0000"],
  );
  assert.deepEqual(ui.teleExportRows([]), []);
  assert.deepEqual(ui.teleExportRows(null), []);
});

// ── opt-in gate ────────────────────────────────────────────────
test("exportFormats is the opt-in gate", () => {
  const ui = loadSmartUi();
  // Absent / falsy → no formats → no buttons (existing specs unchanged).
  assert.deepEqual(ui.exportFormats({}), []);
  assert.deepEqual(ui.exportFormats({ export: false }), []);
  assert.deepEqual(ui.exportFormats({ export: "true" }), []);
  assert.deepEqual(ui.exportFormats(null), []);
  assert.deepEqual(ui.exportFormats(undefined), []);
  // Opted in → both formats, in button order.
  assert.deepEqual(ui.exportFormats({ export: true }), ["csv", "md"]);
  // A subset is honoured (a bare string is tolerated, case-insensitive).
  assert.deepEqual(ui.exportFormats({ export: true, exportFormats: ["md"] }), [
    "md",
  ]);
  assert.deepEqual(ui.exportFormats({ export: true, exportFormats: ["CSV"] }), [
    "csv",
  ]);
  assert.deepEqual(ui.exportFormats({ export: true, exportFormats: "md" }), [
    "md",
  ]);
  // Unknown-only / empty lists fall back to the full set instead of
  // rendering an empty bar.
  assert.deepEqual(ui.exportFormats({ export: true, exportFormats: ["xls"] }), [
    "csv",
    "md",
  ]);
  assert.deepEqual(ui.exportFormats({ export: true, exportFormats: [] }), [
    "csv",
    "md",
  ]);
});

test("a table spec without the opt-in renders no export affordance", () => {
  const spec = {
    type: "table",
    columns: [{ label: "PR" }, { label: "Durum" }],
    rows: [["#163", { text: "APPROVE", tone: "ok" }]],
  };
  // No flag → the markup is exactly the pre-#316 table.
  const plain = classes(renderSpecToTree(spec));
  assert.ok(plain.includes("sui-table-wrap"));
  assert.ok(plain.includes("sui-table"));
  assert.ok(!plain.includes("sui-export"), "no export bar without opt-in");
  assert.ok(!plain.includes("sui-export-btn"));
  // Opted in → two buttons, in the wrap, ahead of the table.
  const opted = classes(
    renderSpecToTree({ ...spec, export: true, exportFormats: ["csv", "md"] }),
  );
  assert.ok(opted.includes("sui-export"));
  assert.equal(
    opted.filter((c) => c === "sui-export-btn").length,
    2,
    "CSV + MD",
  );
  // A narrowed format list narrows the buttons.
  const mdOnly = collect(
    renderSpecToTree({ ...spec, export: true, exportFormats: ["md"] }),
  ).filter((n) => n.className === "sui-export-btn");
  assert.equal(mdOnly.length, 1);
  assert.equal(mdOnly[0].textContent, "MD");
});

test("the CSV button downloads BOM + model, the MD button copies", async () => {
  const spec = {
    type: "table",
    export: true,
    columns: [{ label: "Konu" }],
    rows: [["Test altyapısı"]],
  };
  const tree = renderSpecToTree(spec);
  const buttons = collect(tree).filter((n) => n.className === "sui-export-btn");
  assert.equal(buttons.length, 2);

  // Stub the download plumbing and the clipboard for the two click paths.
  const globals = globalThis as unknown as {
    document?: unknown;
    navigator?: unknown;
  };
  const realDoc = globals.document;
  const realNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const realCreate = URL.createObjectURL;
  const realRevoke = URL.revokeObjectURL;
  // `Blob.text()` decodes UTF-8 and eats a leading BOM (that is what the
  // WHATWG decoder does), so the mark has to be checked on the bytes.
  const blobs: {
    type: string;
    output: () => Promise<string>;
  }[] = [];
  const copied: string[] = [];
  const doc = fakeDocument();
  globals.document = doc;
  (URL as unknown as Record<string, unknown>).createObjectURL = (b: Blob) => {
    blobs.push({
      type: b.type,
      output: async () =>
        new TextDecoder("utf-8", { ignoreBOM: true }).decode(
          await b.arrayBuffer(),
        ),
    });
    return "blob:kervan-test/1";
  };
  (URL as unknown as Record<string, unknown>).revokeObjectURL = () => {};
  Object.defineProperty(globalThis, "navigator", {
    value: {
      clipboard: {
        writeText: (t: string) => {
          copied.push(t);
          return Promise.resolve();
        },
      },
    },
    configurable: true,
    writable: true,
  });
  try {
    buttons[0].fire("click", { preventDefault() {} });
    buttons[1].fire("click", { preventDefault() {} });
    await new Promise((r) => setTimeout(r, 5));
  } finally {
    globals.document = realDoc;
    URL.createObjectURL = realCreate;
    URL.revokeObjectURL = realRevoke;
    if (realNav)
      Object.defineProperty(globalThis, "navigator", {
        ...realNav,
        configurable: true,
      });
  }

  assert.equal(blobs.length, 1, "CSV downloads a file");
  assert.equal(blobs[0].type, "text/csv;charset=utf-8");
  const csv = await blobs[0].output();
  assert.equal(csv.charCodeAt(0), 0xfeff, "the download starts with the BOM");
  assert.equal(csv.slice(1), "Konu\nTest altyapısı");
  assert.deepEqual(copied, ["| Konu |\n| --- |\n| Test altyapısı |"]);
});

test("copyText falls back to a download when the clipboard is unavailable", async () => {
  const ui = loadSmartUi();
  const realNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const restore = () => {
    if (realNav)
      Object.defineProperty(globalThis, "navigator", {
        ...realNav,
        configurable: true,
      });
  };
  try {
    // No Clipboard API at all (plain http, old browser) → fallback runs.
    Object.defineProperty(globalThis, "navigator", {
      value: {},
      configurable: true,
      writable: true,
    });
    let fellBack = 0;
    const r1 = ui.copyText("| a |", () => {
      fellBack++;
    });
    assert.equal(r1, null);
    assert.equal(fellBack, 1);
    // writeText rejecting (permission denied) → fallback runs too.
    Object.defineProperty(globalThis, "navigator", {
      value: {
        clipboard: {
          writeText: () => Promise.reject(new Error("denied")),
        },
      },
      configurable: true,
      writable: true,
    });
    const r2 = (await ui.copyText("| b |", () => {
      fellBack++;
    })) as unknown;
    assert.equal(r2, null);
    assert.equal(fellBack, 2);
    // writeText throwing synchronously → fallback runs.
    Object.defineProperty(globalThis, "navigator", {
      value: {
        clipboard: {
          writeText: () => {
            throw new Error("boom");
          },
        },
      },
      configurable: true,
      writable: true,
    });
    assert.equal(
      ui.copyText("| c |", () => {
        fellBack++;
      }),
      null,
    );
    assert.equal(fellBack, 3);
    // A working clipboard returns the text and never touches the fallback.
    Object.defineProperty(globalThis, "navigator", {
      value: { clipboard: { writeText: () => Promise.resolve() } },
      configurable: true,
      writable: true,
    });
    assert.equal(await ui.copyText("| d |", () => fellBack++), "| d |");
    assert.equal(fellBack, 3);
  } finally {
    restore();
  }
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

// ── source guard ───────────────────────────────────────────────
test("the affordance is gated and wired into both panels", async () => {
  const [js, css] = await Promise.all([
    readFile(join(PUB, "smartui.js"), "utf8"),
    readFile(join(PUB, "style.css"), "utf8"),
  ]);
  // C.table: the bar rides inside the wrap, ahead of the <table> itself…
  assert.ok(
    /const wrap = el\("div", "sui-table-wrap"\)[\s\S]{0,2000}?const formats = exportFormats\(n\);[\s\S]{0,200}?wrap\.appendChild\(\s*exportBar\("table", formats/.test(
      js,
    ),
    "the table export bar must live in sui-table-wrap, behind the gate",
  );
  // telemetry: the bar sits in the feed head, right after the run chip.
  assert.ok(
    /head\.appendChild\(chip\);[\s\S]{0,500}?const formats = exportFormats\(node\);[\s\S]{0,300}?head\.appendChild\(\s*exportBar\("telemetry", formats/.test(
      js,
    ),
    "the telemetry export bar must sit next to the run chip, behind the gate",
  );
  // No ungated call site survives (the pre-review two-argument form).
  assert.ok(
    !/exportBar\("[a-z]+",\s*\(\)\s*=>/.test(js),
    "exportBar is only ever built for opted-in formats",
  );
  // The telemetry export is fed by the same grouped model the panel draws.
  assert.ok(
    /\.map\(teleRow\)\s*\n?\s*\.filter\(Boolean\);[\s\S]{0,500}?exportState\.rows = teleExportRows\(evs, TELEMETRY_MAX_ROWS\);/.test(
      js,
    ),
    "the telemetry export must be fed by the teleRow model",
  );
  assert.ok(
    /const groups = teleGroup\(evs\);/.test(js),
    "the panel still draws teleGroup(evs)",
  );
  assert.ok(
    /function teleExportRows\(evs, cap\)[\s\S]{0,400}?teleGroup\(list\)/.test(
      js,
    ),
    "teleExportRows must read the same teleGroup descriptors",
  );
  assert.ok(
    !/exportBar\("telemetry"[\s\S]{0,200}?querySelector/.test(js),
    "no DOM scraping for the telemetry export",
  );
  // CSV goes through csvText (BOM) and MD through the clipboard.
  assert.ok(/csvText\(m\.columns, m\.rows\)/.test(js), "the CSV path is BOM'd");
  assert.ok(
    /copyText\(md, \(\) =>/.test(js),
    "the MD path copies, with a download fallback",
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
    /el\("button", "sui-export-btn"/.test(section),
    "buttons are text-only",
  );
  assert.ok(css.includes(".sui-export-btn"), "the buttons need styles");
});
