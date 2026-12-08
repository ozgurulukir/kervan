/** Kervan SmartUI — rich in-chat UI renderer (vanilla, no-build)
 *  Protocol: ```smartui fenced JSON (nested tree; a flat {root,elements}
 *  spec is converted automatically)
 *  Level 2: form component → structured action payload round-trip
 *  Level 3: live binding — spec.data binds a whitelisted file; the gateway
 *  watches it and pushes updates over the existing WebSocket
 *  Security: all dynamic content via textContent; href restricted to
 *  http(s); server-side path whitelist.
 *  Theme: uses style.css variables → dark/light compatible.
 */
(function () {
  "use strict";

  // ── helpers ──────────────────────────────────────────────────
  const el = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = String(text);
    return n;
  };
  const escHref = (href) =>
    /^https?:\/\//i.test(String(href)) ? String(href) : "#";
  // Tone tolerance (verified 24A): every consumer guards with
  // TONES.includes(lower(tone)) and falls back to a per-component default
  // ("default"/"info"/"accent"), so unknown/misspelled tones degrade to
  // the default silently — regression-safe by construction.
  const TONES = ["ok", "warn", "error", "info", "accent"];
  // enum tolerance: accept "OK"/"Warn" etc. as well as the lowercase forms
  const lower = (v) => (typeof v === "string" ? v.toLowerCase() : v);
  const clone = (o) => JSON.parse(JSON.stringify(o));

  // ── export: client-side CSV / markdown (#316) ────────────────
  // Serializers are pure (columns + rows in, text out) plus one Blob
  // download affordance. Nothing here talks to the gateway: a panel's own
  // model IS the export, so an operator gets exactly what the panel shows
  // — never a DOM scrape, never a server round-trip.

  /** Flatten a cell (scalar or {text, tone}) to plain text. */
  function cellText(cell) {
    if (cell && typeof cell === "object")
      return String(cell.text == null ? "" : cell.text);
    return cell == null ? "" : String(cell);
  }

  /** Column label: `{label}` objects as documented, bare strings tolerated. */
  function colLabel(c) {
    return c && typeof c === "object" ? cellText(c.label) : cellText(c);
  }

  /** RFC-4180 field: embedded quotes double, and any field carrying a
   *  quote, comma, CR or LF is wrapped in quotes. Cells a spreadsheet
   *  would evaluate as a formula (=, +, -, @, TAB, CR) get a leading
   *  apostrophe, so a hostile cell cannot run on open (CSV injection). */
  function csvField(v) {
    let s = String(v == null ? "" : v);
    if (/^[=+\-@\t\r]/.test(s)) s = "'" + s;
    if (/[",\r\n]/.test(s)) s = '"' + s.replace(/"/g, '""') + '"';
    return s;
  }

  /** Pure: columns + rows → RFC-4180 CSV text (LF line breaks, UTF-8
   *  without a BOM, dot decimals). The header row always leads when columns
   *  are declared; no rows → header only, no columns → no text at all.
   *  `csvText` below is what the download path actually writes (BOM + this
   *  body), so the serializer itself stays composable and testable. */
  function toCsv(columns, rows) {
    const cols = Array.isArray(columns) ? columns : [];
    const body = (Array.isArray(rows) ? rows : []).map((r) =>
      (Array.isArray(r) ? r : []).map((c) => csvField(cellText(c))).join(","),
    );
    if (!cols.length) return body.join("\n");
    const head = cols.map((c) => csvField(colLabel(c))).join(",");
    return [head].concat(body).join("\n");
  }

  /** A download this client writes is opened in a spreadsheet as often as
   *  in an editor, and Excel reads a UTF-8 file without the mark as the
   *  local ANSI page — which mangles exactly the non-ASCII labels the panel
   *  renders ("Test altyapısı", "Durum"). #316 requires the mark, so the
   *  CSV file text is BOM + the RFC-4180 body. The BOM is a byte-order
   *  marker, not data: `toCsv` stays BOM-free so the pure serializer can be
   *  embedded/composed, and every CSV download goes through this wrapper. */
  const CSV_BOM = "\uFEFF";

  /** Pure: the exact CSV file text a download writes (BOM + RFC-4180). */
  function csvText(columns, rows) {
    return CSV_BOM + toCsv(columns, rows);
  }

  /* mdCell: backslashes escaped before pipes (js/incomplete-sanitization). */
  function mdCell(v) {
    return String(v == null ? "" : v)
      .replace(/\\/g, "\\\\")
      .replace(/\|/g, "\\|")
      .replace(/\r?\n/g, " ");
  }

  /** Pure: columns + rows → GitHub-flavoured markdown table. Rows are
   *  padded to the column count so the table always renders; no columns →
   *  "" (there is no table to align against). */
  function toMarkdown(columns, rows) {
    const cols = Array.isArray(columns) ? columns : [];
    if (!cols.length) return "";
    const width = cols.length;
    const line = (cells) => "| " + cells.join(" | ") + " |";
    const out = [
      line(cols.map((c) => mdCell(colLabel(c)))),
      line(cols.map(() => "---")),
    ];
    (Array.isArray(rows) ? rows : []).forEach((r) => {
      const cells = Array.isArray(r) ? r : [];
      const padded = [];
      for (let i = 0; i < width; i++) padded.push(mdCell(cellText(cells[i])));
      out.push(line(padded));
    });
    return out.join("\n");
  }

  /** kervan-<panel>-<YYYY-MM-DD>.<ext> (local date, dot decimals). */
  function exportFilename(panel, format) {
    const d = new Date();
    const p = (x) => String(x).padStart(2, "0");
    return (
      "kervan-" +
      (panel || "panel") +
      "-" +
      d.getFullYear() +
      "-" +
      p(d.getMonth() + 1) +
      "-" +
      p(d.getDate()) +
      "." +
      (format || "txt")
    );
  }

  /** Client-side download: Blob → object URL → synthetic <a download>
   *  click → revoke. The bytes never leave the page. */
  function downloadText(filename, mime, text) {
    const blob = new Blob([String(text == null ? "" : text)], {
      type: mime || "text/plain;charset=utf-8",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = String(filename || "kervan-export.txt");
    a.rel = "noopener";
    a.style.display = "none";
    document.body.appendChild(a);
    a.click();
    if (a.parentNode) a.parentNode.removeChild(a);
    // Revoke on the next tick: revoking in the same task as the click
    // cancels the download on some browsers.
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }

  /** Every format this client can emit, in button order. */
  const EXPORT_FORMATS = ["csv", "md"];

  /** Pure: opt-in gate for the export affordance (#316).
   *  A panel exports only when its spec says `"export": true`; absent, the
   *  renderer draws exactly what it drew before the feature existed, so no
   *  existing spec grows buttons it never asked for. `exportFormats`
   *  narrows the set (a bare string is tolerated); unknown names are
   *  dropped and an unusable value falls back to every format. */
  function exportFormats(node) {
    const n = node && typeof node === "object" ? node : {};
    if (n.export !== true) return [];
    const asked = Array.isArray(n.exportFormats)
      ? n.exportFormats
      : typeof n.exportFormats === "string"
        ? [n.exportFormats]
        : EXPORT_FORMATS;
    const out = [];
    EXPORT_FORMATS.forEach((f) => {
      if (asked.some((a) => lower(a) === f)) out.push(f);
    });
    return out.length ? out : EXPORT_FORMATS.slice();
  }

  /** Copy to the clipboard, falling back to a download when the Clipboard
   *  API is unavailable — it needs a secure context, so a gateway served
   *  over plain http (or an older browser) must still get the markdown out
   *  (#316 edge case). Returns the text on success, null when the fallback
   *  ran; both outcomes are best-effort, never a thrown error. */
  function copyText(text, fallback) {
    const s = String(text == null ? "" : text);
    const nav = typeof navigator === "undefined" ? null : navigator;
    const clip = nav && nav.clipboard;
    const useFallback = () => {
      if (typeof fallback === "function") fallback();
      return null;
    };
    if (!clip || typeof clip.writeText !== "function") return useFallback();
    try {
      const p = clip.writeText(s);
      if (p && typeof p.then === "function")
        return p.then(
          () => s,
          () => useFallback(),
        );
      return s;
    } catch (e) {
      return useFallback();
    }
  }

  /** Panel export affordance: one text-only button per opted-in format
   *  (built with textContent — nothing here can turn spec text into
   *  markup). `getModel` is read at click time, so a live panel always
   *  exports the window it is currently showing. `formats` comes from
   *  `exportFormats(node)`: an empty list means the panel never opted in,
   *  and no bar is built at all. */
  function exportBar(panel, formats, getModel) {
    const wanted = Array.isArray(formats) ? formats : [];
    if (!wanted.length) return null;
    const bar = el("div", "sui-export");
    wanted.forEach((format) => {
      const csv = format === "csv";
      const b = el("button", "sui-export-btn", csv ? "CSV" : "MD");
      b.type = "button";
      b.title = csv
        ? "Download " + panel + " as CSV (client-side, no upload)"
        : "Copy " +
          panel +
          " as a markdown table (downloads a .md file if the clipboard is unavailable)";
      b.addEventListener("click", (ev) => {
        if (ev && ev.preventDefault) ev.preventDefault();
        const m = getModel() || {};
        if (csv) {
          // The file text, not the pure body: the BOM is what makes Excel
          // read the panel's unicode labels as UTF-8.
          downloadText(
            exportFilename(panel, "csv"),
            "text/csv;charset=utf-8",
            csvText(m.columns, m.rows),
          );
          return;
        }
        const md = toMarkdown(m.columns, m.rows);
        copyText(md, () =>
          downloadText(
            exportFilename(panel, "md"),
            "text/markdown;charset=utf-8",
            md,
          ),
        );
      });
      bar.appendChild(b);
    });
    return bar;
  }

  // flat {root, elements} spec → nested tree (cycle/depth/budget guarded, #898)
  function flatToTree(spec) {
    if (!spec || typeof spec !== "object" || spec.root == null) return null;
    const els =
      spec.elements && typeof spec.elements === "object" ? spec.elements : {};
    const visiting = new Set();
    let budget = 1000;
    const build = (id, depth) => {
      if (depth > 50 || budget <= 0) return null;
      const key = String(id ?? "");
      if (visiting.has(key)) return null;
      const e = Object.hasOwn(els, key) ? els[key] : null;
      if (!e || typeof e !== "object") return null;
      budget -= 1;
      visiting.add(key);
      const node = Object.assign(
        { type: String(e.type).toLowerCase() },
        e.props || {},
      );
      if (Array.isArray(e.children) && e.children.length)
        node.children = e.children
          .map((c) => build(c, depth + 1))
          .filter(Boolean);
      visiting.delete(key);
      return node;
    };
    return build(spec.root, 0);
  }

  // ── Live data: transport + dataset store + interpolation ─────
  const pending = new Map();
  let reqSeq = 0;
  const datasets = new Map(); // declaredPath → { resolved, value, specs:Set<entry> }

  function dataRequest(msg) {
    return new Promise((resolve, reject) => {
      // ids only need uniqueness within this page — a counter suffices
      const id = "d" + ++reqSeq;
      const entry = {
        resolve,
        timer: setTimeout(() => {
          clearInterval(entry.iv);
          if (pending.has(id)) {
            pending.delete(id);
            reject(
              new Error("data channel timeout (transport may not be ready)"),
            );
          }
        }, 8000),
        iv: 0,
      };
      pending.set(id, entry);
      // The WS may not be open yet (first render, tab opening) → retry until
      // the transport is ready. The response clears pending; a duplicate
      // snapshot reply is harmless (the server keeps one watcher per path).
      const envelope = () =>
        window.dispatchEvent(
          new CustomEvent("smartui:rpc", {
            detail: Object.assign({ id, op: "watch" }, msg),
          }),
        );
      envelope();
      entry.iv = setInterval(envelope, 600);
    });
  }

  window.addEventListener("smartui:data", (e) => {
    const m = e.detail || {};
    const p = pending.get(m.id);
    if (p) {
      clearTimeout(p.timer);
      clearInterval(p.iv);
      pending.delete(m.id);
      if (m.op === "error") p.reject(new Error(m.message || "data error"));
      else p.resolve(m);
    }
    if (m.op === "update") onDatasetUpdate(m);
  });

  // Fire-and-forget unwatch: the gateway keeps one fs watcher per bound path
  // per socket, so a spec whose message left the DOM must release it.
  let unwatchSeq = 0;
  function sendUnwatch(ds) {
    window.dispatchEvent(
      new CustomEvent("smartui:rpc", {
        detail: {
          id: "u" + ++unwatchSeq,
          action: "data",
          op: "unwatch",
          path: ds.resolved,
        },
      }),
    );
  }

  const buildCtx = (spec) => {
    const ctx = {};
    const decls = spec.data || {};
    for (const name of Object.keys(decls)) {
      const p = String((decls[name] || {}).path ?? "");
      const ds = datasets.get(p);
      if (ds) ctx[name] = ds.value;
    }
    return ctx;
  };

  function onDatasetUpdate(m) {
    let matched = false;
    for (const [key, ds] of datasets) {
      if (ds.resolved !== m.path) continue;
      matched = true;
      ds.value = m.body;
      ds.specs.forEach((entry) => {
        if (!entry.holder.isConnected) {
          ds.specs.delete(entry);
          return;
        }
        entry.holder.innerHTML = "";
        entry.holder.appendChild(renderSpec(entry.spec, buildCtx(entry.spec)));
      });
      if (ds.specs.size === 0) {
        // last render of this binding left the DOM — release the watcher
        datasets.delete(key);
        sendUnwatch(ds);
      }
    }
    return matched;
  }

  const lookup = (obj, dotted) =>
    String(dotted)
      .split(".")
      .reduce((a, k) => (a == null ? undefined : a[k]), obj);

  function substString(s, ctx) {
    return String(s).replace(
      /\{\{\s*([\w-]+(?:\.[\w-]+)*)\s*\}\}/g,
      (_, expr) => {
        const v = lookup(ctx, expr);
        if (v === undefined || v === null) return "—";
        return typeof v === "object" ? JSON.stringify(v) : String(v);
      },
    );
  }

  // ── {% expr %} inline substitution ───────────────────────────
  // Pure helper alongside subst(): replaces {% expr %} with the value of
  // the dotted lookup. Deliberately NO HTML escaping: every SmartUI sink
  // is a text node (el() → textContent, see the security header), so
  // escaped values would render their entities literally — and a "raw"
  // variant would be indistinguishable today while becoming a model-driven
  // HTML-injection path the moment an innerHTML sink appears. If an
  // innerHTML sink is ever introduced, ALL substitution paths need
  // escaping, not just this one. Unresolved → em-dash, matching {{ }}.
  function substInline(str, data) {
    return String(str).replace(
      /\{%\s*([\w-]+(?:\.[\w-]+)*)\s*%\}/g,
      (_, expr) => {
        const v = lookup(data, expr);
        if (v === undefined || v === null) return "—";
        return typeof v === "object" ? JSON.stringify(v) : String(v);
      },
    );
  }

  function subst(node, ctx) {
    if (typeof node === "string")
      return substString(substInline(node, ctx), ctx);
    if (Array.isArray(node)) return node.map((n) => subst(n, ctx));
    if (node && typeof node === "object") {
      const keys = Object.keys(node);
      if (keys.length === 1 && keys[0] === "$ref") {
        const v = lookup(ctx, String(node.$ref));
        if (v !== undefined && v !== null) return v;
        // unresolved → empty for collection fields, placeholder otherwise
        const fallback = /\b(rows|items|children|values|labels|options)\b/.test(
          String(node.$ref),
        )
          ? []
          : "—";
        return node.$default !== undefined ? node.$default : fallback;
      }
      const out = {};
      for (const k of keys) out[k] = subst(node[k], ctx);
      return out;
    }
    return node;
  }

  // ── bileşenler ───────────────────────────────────────────────
  const C = {};

  const HEADING_LEVELS = [1, 2, 3, 4, 5, 6];

  C.heading = (n) =>
    el(
      "div",
      "sui-heading" +
        (HEADING_LEVELS.includes(n.level) ? " sui-h" + n.level : ""),
      n.text,
    );

  C.text = (n) => el("p", "sui-text", n.text);

  C.card = (n) => {
    const tone = TONES.includes(lower(n.tone)) ? lower(n.tone) : "default";
    const c = el("div", "sui-card sui-tone-" + tone);
    if (n.title) c.appendChild(el("div", "sui-card-title", n.title));
    (n.children || []).forEach((ch) => c.appendChild(renderNode(ch)));
    return c;
  };

  C.metrics = (n) => {
    const row = el("div", "sui-metrics");
    (n.items || []).forEach((m) => {
      const t = el(
        "div",
        "sui-metric" +
          (m.tone && TONES.includes(lower(m.tone))
            ? " sui-tone-" + lower(m.tone)
            : ""),
      );
      t.appendChild(el("div", "sui-metric-value", m.value));
      t.appendChild(el("div", "sui-metric-label", m.label));
      if (m.delta) {
        const d = el(
          "div",
          "sui-metric-delta " +
            (String(m.delta).startsWith("-") ? "sui-neg" : "sui-pos"),
          m.delta,
        );
        t.appendChild(d);
      }
      row.appendChild(t);
    });
    return row;
  };

  C.table = (n) => {
    const wrap = el("div", "sui-table-wrap");
    const t = el("table", "sui-table");
    const thead = el("thead");
    const trh = el("tr");
    (n.columns || []).forEach((c) => {
      const th = el("th", null, c.label);
      if (c.width)
        th.style.width =
          typeof c.width === "number" ? c.width + "%" : String(c.width);
      if (c.align === "right" || c.align === "center")
        th.style.textAlign = c.align;
      trh.appendChild(th);
    });
    thead.appendChild(trh);
    t.appendChild(thead);
    const tb = el("tbody");
    (n.rows || []).forEach((r) => {
      const tr = el("tr");
      (Array.isArray(r) ? r : []).forEach((cell, i) => {
        const col = (n.columns || [])[i] || {};
        const td = el("td");
        const o =
          typeof cell === "object" && cell !== null ? cell : { text: cell };
        if (o.tone && TONES.includes(lower(o.tone)))
          td.appendChild(
            el("span", "sui-badge sui-tone-" + lower(o.tone), o.text),
          );
        else td.appendChild(document.createTextNode(String(o.text ?? "")));
        if (col.align === "right" || col.align === "center")
          td.style.textAlign = col.align;
        tr.appendChild(td);
      });
      tb.appendChild(tr);
    });
    t.appendChild(tb);
    // #316: opt-in. The export reads the spec model (columns/rows), not the
    // DOM — what an operator downloads is exactly what the table shows. A
    // spec without `"export": true` renders the table alone, byte for byte
    // what it rendered before the feature existed.
    const formats = exportFormats(n);
    if (formats.length)
      wrap.appendChild(
        exportBar("table", formats, () => ({
          columns: n.columns,
          rows: n.rows,
        })),
      );
    wrap.appendChild(t);
    return wrap;
  };

  C.status = (n) => {
    const box = el("div", "sui-status");
    (n.items || []).forEach((s) => {
      const state = ["ok", "warn", "error", "info", "running"].includes(
        lower(s.state),
      )
        ? lower(s.state)
        : "info";
      const icon = { ok: "✓", warn: "!", error: "✕", info: "i", running: "…" }[
        state
      ];
      const row = el("div", "sui-status-row");
      row.appendChild(el("span", "sui-dot sui-state-" + state, icon));
      row.appendChild(el("span", "sui-status-label", s.label));
      if (s.detail) row.appendChild(el("span", "sui-status-detail", s.detail));
      box.appendChild(row);
    });
    return box;
  };

  C.alert = (n) => {
    const tone = TONES.includes(lower(n.tone)) ? lower(n.tone) : "info";
    const a = el("div", "sui-alert sui-tone-" + tone);
    if (n.title) a.appendChild(el("div", "sui-alert-title", n.title));
    if (n.text) a.appendChild(el("div", "sui-alert-text", n.text));
    return a;
  };

  C.progress = (n) => {
    const max = Number(n.max) || 100;
    const v = Math.max(0, Math.min(max, Number(n.value) || 0));
    const tone = TONES.includes(lower(n.tone)) ? lower(n.tone) : "accent";
    const w = el("div", "sui-progress");
    const head = el("div", "sui-progress-head");
    head.appendChild(el("span", null, n.label));
    head.appendChild(el("span", "sui-progress-val", v + " / " + max));
    w.appendChild(head);
    const bar = el("div", "sui-progress-bar");
    const fill = el("div", "sui-progress-fill sui-tone-" + tone);
    fill.style.width = (v / max) * 100 + "%";
    bar.appendChild(fill);
    w.appendChild(bar);
    return w;
  };

  C.list = (n) => {
    const l = el(n.ordered ? "ol" : "ul", "sui-list");
    (n.items || []).forEach((it) => {
      const o = typeof it === "object" && it !== null ? it : { text: it };
      const li = el("li");
      if (o.href) {
        const a = el("a", null, o.text);
        a.href = escHref(o.href);
        a.target = "_blank";
        a.rel = "noopener";
        li.appendChild(a);
      } else li.textContent = String(o.text ?? "");
      li.appendChild(document.createTextNode(o.detail ? " — " + o.detail : ""));
      l.appendChild(li);
    });
    return l;
  };

  C.links = (n) => {
    const row = el("div", "sui-links");
    (n.items || []).forEach((l) => {
      const a = el("a", "sui-chip", l.label);
      a.href = escHref(l.href);
      a.target = "_blank";
      a.rel = "noopener";
      row.appendChild(a);
    });
    return row;
  };

  C.actions = (n) => {
    const row = el("div", "sui-actions");
    (n.items || []).forEach((a) => {
      const b = el("button", "sui-btn", a.label);
      b.type = "button";
      b.onclick = () =>
        window.dispatchEvent(
          new CustomEvent("smartui:send", { detail: a.prompt ?? a.label }),
        );
      row.appendChild(b);
    });
    return row;
  };

  C.kv = (n) => {
    const g = el("div", "sui-kv");
    (n.items || []).forEach((kv) => {
      g.appendChild(el("div", "sui-kv-k", kv.k));
      g.appendChild(el("div", "sui-kv-v", kv.v));
    });
    return g;
  };

  C.timeline = (n) => {
    const t = el("div", "sui-timeline");
    (n.items || []).forEach((it) => {
      const tone = TONES.includes(lower(it.tone)) ? lower(it.tone) : "default";
      const row = el("div", "sui-tl-row");
      row.appendChild(el("span", "sui-tl-dot sui-tone-" + tone));
      const body = el("div", "sui-tl-body");
      const head = el("div", "sui-tl-head");
      head.appendChild(el("span", "sui-tl-title", it.title));
      if (it.when) head.appendChild(el("span", "sui-tl-when", it.when));
      body.appendChild(head);
      if (it.detail) body.appendChild(el("div", "sui-tl-detail", it.detail));
      row.appendChild(body);
      t.appendChild(row);
    });
    return t;
  };

  // Level 3: chart — pure CSS bar chart; values/labels can bind live via $ref
  C.chart = (n) => {
    const labels = Array.isArray(n.labels) ? n.labels.map(String) : [];
    const values = Array.isArray(n.values)
      ? n.values.map(Number).filter((x) => Number.isFinite(x))
      : [];
    const max = Math.max(1, ...values);
    const box = el("div", "sui-chart");
    if (n.title) box.appendChild(el("div", "sui-chart-title", n.title));
    const plot = el("div", "sui-chart-plot");
    labels.forEach((lb, i) => {
      const v = values[i] || 0;
      const col = el("div", "sui-chart-col");
      const bar = el(
        "div",
        "sui-chart-bar sui-tone-" +
          (TONES.includes(lower(n.tone)) ? lower(n.tone) : "accent"),
      );
      bar.style.height = Math.max(3, Math.round((v / max) * 100)) + "%";
      bar.title = lb + ": " + v;
      col.appendChild(bar);
      col.appendChild(el("span", "sui-chart-lab", lb));
      plot.appendChild(col);
    });
    box.appendChild(plot);
    // a11y summary: text alternative describing the bars for screen readers
    box.setAttribute("role", "img");
    box.setAttribute(
      "aria-label",
      (n.title ? n.title + " — " : "") +
        "chart, " +
        values.length +
        " points: " +
        labels.map((l, i) => l + " " + (values[i] ?? 0)).join(", "),
    );
    return box;
  };

  // Level 2: form — structured action round-trip with a correlated ack
  // (#159). A submit stamps a page-unique id, hands the payload to the
  // page bridge (app.js forwards it as a WS "form" action), and renders
  // inline feedback folded from `formAck` messages: pending → success /
  // error, with a deadline failing the state when no ack arrives (socket
  // died, or no bridge at all — e.g. the static demo pages). The
  // submission itself is never retried: every forward becomes a fresh
  // agent prompt, so a retry could double-fire — only the ack has a
  // deadline.
  const FORM_ACK_TIMEOUT_MS = 8000;
  let formSeq = 0;

  /** Pure: the correlated wire payload for one submit. The id rides the
   *  envelope — never inside the agent-visible form JSON, whose shape is
   *  the stable `[smartui:form] {form, action, values}` contract. */
  function formSubmitPayload(n, values, id) {
    return {
      id,
      form: n.name ?? "form",
      action: n.action ?? "submit",
      values,
    };
  }

  /** Pure: fold one formAck message into a submission's feedback state.
   *  state is null while nothing is in flight, else
   *  { id, phase: "pending"|"success"|"error", message, deadline }.
   *  Latest ack for the id wins — the immediate "submitted" ack can still
   *  be corrected by a later failure from the forward path — but the first
   *  error sticks (no success resurrection), acks for other ids and junk
   *  messages are ignored, and once past the deadline a pending state
   *  fails as a timeout that nothing can clear. */
  function formFeedbackNext(state, msg, now) {
    if (!state) return state;
    if (state.phase === "pending" && now >= state.deadline)
      return {
        id: state.id,
        phase: "error",
        message: "no confirmation received (timeout)",
      };
    if (!msg || typeof msg !== "object" || msg.id !== state.id) return state;
    if (state.phase === "error") return state;
    if (msg.ok === false)
      return {
        id: state.id,
        phase: "error",
        message: String(msg.message || "submission failed"),
      };
    return {
      id: state.id,
      phase: "success",
      message: String(msg.message || "sent"),
    };
  }

  // Shared form-ack dispatch (issue #182 teardown): one window listener
  // folds acks into every live form and releases detached ones, and each
  // new form sweeps the registry on registration. Per-form window
  // listeners could only self-release when the NEXT ack happened to fire
  // while the form was already detached, so a removed form kept its
  // listener + closure alive indefinitely on form-heavy pages.
  const liveForms = new Set();

  /** Pure partition of form registry entries into connected and detached.
   *  The teardown contract: a detached form is never folded again and is
   *  released from the registry at the next ack or registration. */
  function partitionLiveForms(entries) {
    const live = [];
    const detached = [];
    for (const entry of entries) {
      (entry.f && entry.f.isConnected ? live : detached).push(entry);
    }
    return { live, detached };
  }

  function reapDetachedForms() {
    for (const entry of partitionLiveForms(liveForms).detached)
      liveForms.delete(entry);
  }

  window.addEventListener("smartui:form-ack", (e) => {
    const parts = partitionLiveForms(liveForms);
    parts.detached.forEach((entry) => liveForms.delete(entry));
    const detail = e && e.detail;
    parts.live.forEach((entry) => entry.fold(detail));
  });

  C.form = (n) => {
    const f = el("div", "sui-form");
    if (n.title) f.appendChild(el("div", "sui-card-title", n.title));
    const state = {};
    (n.fields || []).forEach((fd) => {
      const row = el("label", "sui-field");
      row.appendChild(el("span", "sui-field-label", fd.label ?? fd.name));
      let input;
      if (fd.type === "select") {
        input = el("select", "sui-input");
        (fd.options || []).forEach((o) => {
          const ov = typeof o === "object" && o !== null ? o.value : o;
          const ol = typeof o === "object" && o !== null ? o.label : o;
          const opt = el("option", null, ol);
          opt.value = ov;
          if (String(fd.value) === String(ov)) opt.selected = true;
          input.appendChild(opt);
        });
      } else if (fd.type === "checkbox") {
        input = el("input", "sui-check");
        input.type = "checkbox";
        input.checked = !!fd.value;
      } else {
        input = el("input", "sui-input");
        input.type = "text";
        if (fd.placeholder) input.placeholder = fd.placeholder;
        if (fd.value != null) input.value = fd.value;
      }
      const name = fd.name ?? "field" + Object.keys(state).length;
      state[name] = () =>
        fd.type === "checkbox" ? input.checked : input.value;
      row.appendChild(input);
      f.appendChild(row);
    });
    const btn = el("button", "sui-btn sui-form-submit", n.submit ?? "Submit");
    btn.type = "button";
    const feedback = el("div", "sui-form-feedback");
    let fbState = null; // formFeedbackNext state machine value
    let fbTimer = 0;
    const renderFeedback = () => {
      feedback.innerHTML = "";
      if (!fbState) return;
      if (fbState.phase === "pending")
        feedback.appendChild(el("span", "sui-badge sui-tone-info", "sending…"));
      else if (fbState.phase === "success")
        feedback.appendChild(
          el("span", "sui-badge sui-tone-ok", "✓ " + fbState.message),
        );
      else
        feedback.appendChild(
          el("span", "sui-badge sui-tone-error", "✕ " + fbState.message),
        );
    };
    const foldFeedback = (msg, now) => {
      const next = formFeedbackNext(
        fbState,
        msg,
        now == null ? Date.now() : now,
      );
      if (next === fbState) return;
      fbState = next;
      renderFeedback();
    };
    // Ack handling rides the shared window listener (issue #182): the
    // form registers itself and is folded while connected; the registry
    // reaps it once detached (next ack or next form registration).
    reapDetachedForms();
    liveForms.add({ f, fold: foldFeedback });
    btn.onclick = () => {
      const values = {};
      Object.keys(state).forEach((k) => {
        values[k] = state[k]();
      });
      const id = "f" + ++formSeq;
      fbState = {
        id,
        phase: "pending",
        message: "",
        deadline: Date.now() + FORM_ACK_TIMEOUT_MS,
      };
      renderFeedback();
      if (fbTimer) clearTimeout(fbTimer);
      fbTimer = setTimeout(() => {
        fbTimer = 0;
        if (!f.isConnected) {
          // The form left the DOM with no ack in sight — nothing to fold.
          // The shared registry releases the detached entry at the next
          // ack or form registration.
          return;
        }
        foldFeedback(null); // past the deadline the fold decides
      }, FORM_ACK_TIMEOUT_MS);
      window.dispatchEvent(
        new CustomEvent("smartui:form", {
          detail: formSubmitPayload(n, values, id),
        }),
      );
    };
    f.appendChild(btn);
    f.appendChild(feedback);
    return f;
  };

  // ── activity-feed: fleet event timeline + session-wake chip ──
  // Fetches the rotating event feed through the data channel (tail=N →
  // gateway returns the last N JSONL rows). The data request also binds a
  // gateway watcher (push on change); the 5s poll stays as a change-gated
  // fallback — the timeline rebuilds only when the newest row changed, so
  // idle polls cost one snapshot reply and a chip age refresh. New
  // mailbox.delivered correlation ids dispatch "kervan:mailbox-delivered"
  // so app.js can drive the mailbox panel's existing refresh path.
  const FEED_PATH = "events/live.jsonl";
  const FEED_POLL_MS = 5000;
  const FEED_MAX_ROWS = 200;
  // #317: keystrokes land as one rebuild — long enough to swallow a burst of
  // typing, short enough that the list feels live.
  const FEED_SEARCH_DEBOUNCE_MS = 120;
  // #317: the kind families the toolbar offers. A value ending in `.*` is a
  // prefix family (`fixture.run.*` matches fixture.run.end / .skip / …),
  // anything else is an exact kind. This is a shortcut list, not a whitelist:
  // the free-text box still matches every kind the feed carries.
  const FEED_KIND_OPTIONS = [
    { value: "dispatch.remote", label: "dispatch.remote" },
    { value: "fixture.run.*", label: "fixture.run.*" },
    { value: "mailbox.*", label: "mailbox.*" },
    { value: "trust.*", label: "trust.*" },
  ];
  // #317: tone chips are mutually exclusive — `feedTone` decides the tone
  // (so an `ok:false` dispatch.remote lands under "errors only").
  const FEED_TONE_OPTIONS = [
    { value: "error", label: "errors only" },
    { value: "warn", label: "warnings only" },
  ];

  /** Pure: tone class suffix for a feed event. An explicit `ok === false`
   *  means failure regardless of kind — the mesh gate and mid-flight
   *  dispatch failures emit under the success-sounding `dispatch.remote`
   *  kind (and `task.completed` can report a failed run), so the color must
   *  follow the verdict, not the name. Events without `ok` tone by kind:
   *  `mailbox.escalation` warned ahead of its info-toned `mailbox.*`
   *  siblings, a governance skip (`fixture.run.skip`, issue #172) warned
   *  so an audit rejection never renders as a green success, and the
   *  workspace-trust family split by decision polarity — a grant accents,
   *  a revocation or refusal errors, and a prompt or shadow-mode sighting
   *  warns (all five fell through to green `ok` before Faz 3). */
  function feedTone(ev) {
    if (ev && ev.ok === false) return "error";
    const k = String((ev && ev.kind) || "");
    if (k === "trust.granted") return "accent";
    if (k === "trust.revoked" || k === "trust.blocked") return "error";
    if (k === "trust.prompted" || k === "workspace.untrusted") return "warn";
    if (k === "fixture.run.skip") return "warn";
    if (/error|fail|crash/.test(k)) return "error";
    if (/warn|escalat/.test(k)) return "warn";
    if (/wake|session/.test(k)) return "accent";
    if (/mailbox/.test(k)) return "info";
    return "ok";
  }

  /** Pure: emoji badge for workspace-trust feed records (null otherwise).
   *  Trust decisions are security-salient audit rows — a shadow-mode
   *  sighting, a grant, or a revocation must be readable at a glance, not
   *  buried in the summary line, so each kind carries a distinct icon and
   *  the row's tooltip names the workspace: canonical path first, then
   *  scope / via / reason when the record carries them (granted events
   *  carry scope+via; revoked and untrusted carry the path only; blocked
   *  adds the refusal reason). Icons match app.js's trust-dialog emojis. */
  function feedTrustBadge(ev) {
    const icons = {
      "trust.granted": "\u{1F6E1}\uFE0F",
      "trust.prompted": "\u{1F6E1}\uFE0F",
      "trust.revoked": "\u{1F534}",
      "trust.blocked": "\u26D4\uFE0F",
      "workspace.untrusted": "\u26A0\uFE0F",
    };
    const k = String((ev && ev.kind) || "");
    const icon = icons[k];
    if (!icon) return null;
    const bits = [];
    if (ev && ev.canonical_path) bits.push(String(ev.canonical_path));
    if (ev && ev.scope) bits.push("scope=" + ev.scope);
    if (ev && ev.via) bits.push("via=" + ev.via);
    if (ev && ev.reason) bits.push("reason=" + ev.reason);
    return { icon, tooltip: bits.join(" \u00B7 ") || k };
  }

  function feedTime(ts) {
    const d = new Date(ts);
    return isNaN(d.getTime()) ? String(ts || "—") : d.toLocaleTimeString();
  }

  /** Pure: 8-char node badge text. Feed `node` values arrive in two
   *  shapes — the full URN (`dispatch.remote` emits the peer's node URN)
   *  and the bare hex id (`mailbox.*` emitters strip the prefix) — so the
   *  URN prefix is stripped before slicing, otherwise every badge would
   *  show the constant "urn:kerv" instead of node identity. */
  function nodeBadge(node) {
    return String(node ?? "")
      .replace(/^urn:kervan:node:/, "")
      .slice(0, 8);
  }

  function wakeAge(ts) {
    const d = new Date(ts);
    if (isNaN(d.getTime())) return null;
    const s = Math.max(0, Math.floor((Date.now() - d.getTime()) / 1000));
    if (s < 60) return s + "s ago";
    if (s < 3600) return Math.floor(s / 60) + "m ago";
    if (s < 86400) return Math.floor(s / 3600) + "h ago";
    return Math.floor(s / 86400) + "d ago";
  }

  /** One-line summary: known framing keys dropped, extras joined. */
  function feedSummary(ev) {
    const skip = { ts: 1, kind: 1, node: 1, correlation_id: 1 };
    const parts = [];
    for (const k of Object.keys(ev)) {
      if (skip[k]) continue;
      const v = typeof ev[k] === "object" ? JSON.stringify(ev[k]) : ev[k];
      parts.push(k + "=" + v);
    }
    return parts.length ? parts.join(" ") : "—";
  }

  /** Pure: event identity for the rotation merge. The JSONL feed carries
   *  no sequence numbers — ts (RFC 3339, emitted under the feed mutex, so
   *  wall-order equals file-order) + kind + correlation_id together are
   *  unique per emitted record, and the same record read from two file
   *  generations carries identical fields. The join renders absent fields
   *  as the literal "undefined" sentinel — safe because the emitter stamps
   *  ns-precision RFC 3339 ts under the feed mutex, so two distinct
   *  records never collapse onto one key — and framing-less rows
   *  (unparseable lines arrive as { line }) never reach the join: they
   *  fall back to full-content identity. */
  function feedKey(ev) {
    if (ev.ts == null && ev.kind == null) return JSON.stringify(ev);
    return (
      String(ev.ts) + "\n" + String(ev.kind) + "\n" + String(ev.correlation_id)
    );
  }

  /** Pure: merge the previous view window with a freshly read body so the
   *  feed survives rotation (#159). A rotation resets live.jsonl to a few
   *  new rows and the gateway correctly serves the new generation — but
   *  the operator's visible history would reset with it. Union prev +
   *  next, dedupe by event identity (idempotent for the overlap a tail
   *  window produces on normal appends), keep the newest `cap` rows: prior
   *  entries persist until the new file alone covers the view window.
   *  Rows arrive oldest-first and come back oldest-first; non-object rows
   *  are dropped (the render filters them anyway). */
  function mergeFeedRows(prev, next, cap) {
    const merged = (Array.isArray(prev) ? prev : []).filter(
      (ev) => ev && typeof ev === "object",
    );
    const seen = new Set(merged.map(feedKey));
    for (const ev of Array.isArray(next) ? next : []) {
      if (!ev || typeof ev !== "object") continue;
      const key = feedKey(ev);
      if (seen.has(key)) continue;
      seen.add(key);
      merged.push(ev);
    }
    return merged.slice(-Math.max(1, cap));
  }

  // ── tier-1 feed search (#317) ───────────────────────────────
  // Client-side only: the filter runs over the rotation-merged window the
  // panel already holds, so a keystroke never refetches — the gateway's
  // `?search=` / `?kind=` surface (tier 2) stays untouched, and nothing
  // about the query leaves the page.

  /** Pure: normalise a search query — trim + lowercase. Trimming means a
   *  stray trailing space cannot hide every row; lowercasing makes the
   *  substring match case-insensitive on both sides. */
  function feedQuery(q) {
    return String(q == null ? "" : q)
      .trim()
      .toLowerCase();
  }

  /** Pure: does one feed event match a normalised query? Case-insensitive
   *  substring over every field the row renders — kind, agent / peer alias,
   *  node, correlation id, the raw timestamp and the joined summary (which
   *  also carries extras such as reason / fixture / canonical_path), so
   *  `dispatch.remote`, a node id, a correlation id or a reason fragment all
   *  find their row. The haystack is built and probed with `indexOf` on a
   *  plain string: the query is never compiled as a regex (no `RegExp`
   *  syntax to abuse, no ReDoS) and never reaches the DOM. */
  function feedMatch(ev, q) {
    if (!ev || typeof ev !== "object") return false;
    if (!q) return true;
    const hay = [
      ev.kind,
      ev.agent,
      ev.alias,
      ev.node,
      ev.correlation_id,
      ev.ts,
      feedSummary(ev),
    ]
      .filter((v) => v != null)
      .join("\n")
      .toLowerCase();
    return hay.indexOf(q) !== -1;
  }

  /** Pure: the kind predicate (#317). An empty selector matches every row;
   *  a value ending in `.*` is a prefix family (`fixture.run.*` finds
   *  fixture.run.end / .skip / …), anything else is an exact kind. Compared
   *  case-insensitively against `ev.kind` only — free text still searches
   *  everything a row renders, so the dropdown is a shortcut, not a gate. */
  function feedKindMatch(ev, kind) {
    const want = String(kind == null ? "" : kind)
      .trim()
      .toLowerCase();
    if (!want) return true;
    if (!ev || typeof ev !== "object") return false;
    const have = String(ev.kind == null ? "" : ev.kind).toLowerCase();
    if (!have) return false;
    if (want.slice(-2) === ".*") return have.indexOf(want.slice(0, -1)) === 0;
    return have === want;
  }

  /** Pure: the tone predicate (#317) — "errors only" / "warnings only".
   *  Tone comes from the same `feedTone` the row colour uses, so the chip
   *  agrees with the dot: an `ok:false` dispatch.remote counts as an error
   *  and a `fixture.run.skip` as a warning. An empty selection matches all. */
  function feedToneMatch(ev, tone) {
    const want = String(tone == null ? "" : tone)
      .trim()
      .toLowerCase();
    if (!want) return true;
    if (!ev || typeof ev !== "object") return false;
    return feedTone(ev) === want;
  }

  /** Pure: normalise the filter state (#317). Every entry point accepts
   *  either a bare query string (the tier-1 shorthand the text box and the
   *  pre-composition call sites use) or the composed `{ q, kind, tone }`
   *  object; anything absent means "no constraint on this axis". Unknown
   *  tone values degrade to "no tone" rather than hiding the feed. */
  function feedFilterState(filter) {
    if (filter == null || typeof filter !== "object")
      return { q: feedQuery(filter), kind: "", tone: "" };
    const tone = String(filter.tone == null ? "" : filter.tone)
      .trim()
      .toLowerCase();
    return {
      q: feedQuery(filter.q),
      kind: String(filter.kind == null ? "" : filter.kind)
        .trim()
        .toLowerCase(),
      tone: tone === "error" || tone === "warn" ? tone : "",
    };
  }

  /** Pure: does this filter constrain anything? When it does not, the panel
   *  takes the identity path — the unfiltered window IS the drawn view, the
   *  hidden count is 0 and the empty text is the spec's own. */
  function feedFilterActive(filter) {
    const f = feedFilterState(filter);
    return Boolean(f.q || f.kind || f.tone);
  }

  /** Pure: do all three predicates pass (#317)? Text AND kind AND tone —
   *  composition is the whole point: `mailbox` + `mailbox.*` + "warnings
   *  only" must yield escalation rows and nothing else. */
  function feedPass(ev, filter) {
    const f = feedFilterState(filter);
    if (!ev || typeof ev !== "object") return false;
    return (
      feedMatch(ev, f.q) &&
      feedKindMatch(ev, f.kind) &&
      feedToneMatch(ev, f.tone)
    );
  }

  /** Pure: filter the feed window (#317). An empty/blank/unconstrained
   *  filter returns the input array itself — identity, no copy — so the
   *  unfiltered path allocates and mutates nothing. Non-object rows
   *  (unparseable lines arrive as `{ line }`, junk as anything) are left to
   *  the view pass, exactly as before: the filter only ever removes rows. */
  function feedFilter(rows, filter) {
    const list = Array.isArray(rows) ? rows : [];
    if (!feedFilterActive(filter)) return list;
    return list.filter((ev) => feedPass(ev, filter));
  }

  /** Pure: the rows the timeline draws — the (optionally filtered) window,
   *  junk dropped, capped to FEED_MAX_ROWS and reversed newest-first.
   *  Order matters: the filter sees the WHOLE merged window and only then
   *  does the DOM cap apply, so a query can still reach a row the cap would
   *  have scrolled away — while the number of drawn rows stays bounded. */
  function feedView(rows, filter) {
    return feedFilter(rows, filter)
      .filter((ev) => ev && typeof ev === "object")
      .slice(-FEED_MAX_ROWS)
      .reverse();
  }

  /** Pure: the panel's empty-state line (#317). `visible` rows are drawn →
   *  nothing to say (empty string). Otherwise a filter that hid `hidden` of
   *  the window's rows says so (`n of m rows hidden by filter`), and only a
   *  genuinely empty feed falls back to the spec's own `emptyText`. Keeping
   *  this pure is what makes the counter testable without a DOM: the render
   *  passes `feedEmptyText(evs.length, hidden, node.emptyText)`. */
  function feedEmptyText(visible, hidden, emptyText) {
    const v = Math.max(0, Number(visible) || 0);
    const h = Math.max(0, Number(hidden) || 0);
    if (v > 0) return "";
    if (h > 0)
      return (
        h +
        " of " +
        (v + h) +
        (v + h === 1 ? " row hidden by filter" : " rows hidden by filter")
      );
    return String(emptyText || "No fleet events yet.");
  }

  /** Pure: the rebuild signature (#317). Between polls the panel rebuilds
   *  its DOM only when this string changes, so it carries everything the
   *  draw depends on: the normalised filter (query + kind + tone), the
   *  visible set, and the hidden count.
   *  - without the query a keystroke changed nothing the gate could see and
   *    typing produced no re-render at all;
   *  - without the hidden count a filter that hides EVERY row pinned the
   *    visible set at 0 rows / no newest ts, so a growing window never
   *    changed the signature and the "n rows hidden" line went stale. */
  function feedSig(view, filter, hidden) {
    const evs = Array.isArray(view) ? view : [];
    const f = feedFilterState(filter);
    const n = evs.length;
    const hid = Math.max(0, Number(hidden) || 0);
    return (
      f.q +
      "|" +
      f.kind +
      "|" +
      f.tone +
      "|" +
      n +
      ":" +
      (n ? String(evs[0].ts) : "") +
      "|" +
      hid
    );
  }

  // ── tier-1 feed reactions (#318) ─────────────────────────────
  // Operator triage state ("looked at this one", "this row is noise") with
  // ZERO server surface: the map lives in this browser's localStorage, keyed
  // by the same event identity the rotation merge dedupes on, so a reaction
  // follows its row across the 1 MiB rollover. The store is INJECTED into
  // every helper (`load / toggle / save`), so the whole contract is
  // node-testable without a DOM or a real localStorage — and tier 2 (a
  // gateway-appended `events/reactions.jsonl`) can slot in behind the same
  // three functions without touching the render path.
  // Honesty about the tier: localStorage is per-browser, per-origin,
  // UNAUTHENTICATED and unbounded-untrusted (any script on the origin, or
  // the operator by hand, can write it). A reaction is therefore UI state
  // only — it never becomes a governance signal, and it never touches the
  // row's tone: `ok:false` stays red whatever the thumbs say.
  const REACTION_NS = "kervan.smartui.feed.reactions.v1";
  // Fixed allowlist — thumbs up / down, no free-typed glyphs. A value
  // outside this set never reaches the DOM (the labels/glyphs come from the
  // table, not from storage) and is dropped on read.
  const REACTION_SET = [
    { value: "up", glyph: "\u{1F44D}", label: "Mark useful" },
    { value: "down", glyph: "\u{1F44E}", label: "Mark not useful" },
  ];

  /** Pure: the allowlisted form of a reaction value ("" when it is not one).
   *  The only gate between stored data and the DOM. */
  function reactionValue(v) {
    const s = String(v == null ? "" : v);
    for (const r of REACTION_SET) if (r.value === s) return s;
    return "";
  }

  /** Pure: the storage key for one feed event — the rotation-merge identity
   *  (ts / kind / correlation_id). A named wrapper rather than a bare reuse:
   *  the merge key and the storage key are two contracts that happen to
   *  agree today, and react → rotate → react the same row must stay ONE
   *  stored value. Non-object rows have no identity to react to (""). */
  function reactionKey(ev) {
    if (!ev || typeof ev !== "object") return "";
    return feedKey(ev);
  }

  /** The browser's localStorage, or null. Even the property ACCESS throws in
   *  a partitioned / cookie-blocked context, so it is guarded; without a
   *  store the reactions still work for this page view, in memory. */
  function feedStorage() {
    try {
      return window.localStorage || null;
    } catch (e) {
      return null;
    }
  }

  /** Pure, injected storage: read the reaction map. An absent key, corrupt
   *  JSON, a non-object body or a throwing store all degrade to `{}` — a
   *  broken store must never break the feed — and every value is filtered
   *  through the allowlist on the way in. */
  function loadReactions(storage, ns) {
    const out = {};
    if (!storage || typeof storage.getItem !== "function") return out;
    let raw;
    try {
      raw = storage.getItem(String(ns || REACTION_NS));
    } catch (e) {
      return out;
    }
    if (raw == null || raw === "") return out;
    let parsed;
    try {
      parsed = JSON.parse(String(raw));
    } catch (e) {
      return out;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed))
      return out;
    for (const k of Object.keys(parsed)) {
      const v = reactionValue(parsed[k]);
      if (k && v) out[k] = v;
    }
    return out;
  }

  /** Pure: toggle one row's reaction → a NEW map (the argument is never
   *  mutated, so equality checks and tests stay honest).
   *  - the stored value again → cleared (a second click un-reacts);
   *  - the other value → replaces it (one row, at most one reaction);
   *  - a value outside the allowlist → nothing stored. */
  function toggleReaction(map, key, next) {
    const out = {};
    if (map && typeof map === "object" && !Array.isArray(map)) {
      for (const k of Object.keys(map)) {
        const v = reactionValue(map[k]);
        if (k && v) out[k] = v;
      }
    }
    if (!key) return out;
    const want = reactionValue(next);
    if (!want) return out;
    if (out[key] === want) delete out[key];
    else out[key] = want;
    return out;
  }

  /** Pure, injected storage: write the map back, allowlist-filtered.
   *  Returns true when the store accepted it; a full / read-only / missing
   *  store (quota, private mode, no localStorage) returns false and the
   *  caller keeps its in-memory map — a reaction must never throw into the
   *  render path. */
  function saveReactions(storage, ns, map) {
    if (!storage || typeof storage.setItem !== "function") return false;
    const out = {};
    if (map && typeof map === "object" && !Array.isArray(map)) {
      for (const k of Object.keys(map)) {
        const v = reactionValue(map[k]);
        if (k && v) out[k] = v;
      }
    }
    try {
      storage.setItem(String(ns || REACTION_NS), JSON.stringify(out));
      return true;
    } catch (e) {
      return false;
    }
  }

  /** Pure: the allowlist paired with its pressed state for one row — the
   *  whole draw model of a reaction bar. */
  function reactionState(map, key) {
    const cur =
      map && typeof map === "object" && key ? String(map[key] || "") : "";
    return REACTION_SET.map((r) => ({
      value: r.value,
      glyph: r.glyph,
      label: r.label,
      pressed: cur === r.value,
    }));
  }

  /** Paint an already-built bar from the store. `aria-pressed` and the
   *  pressed class are attributes of the DATA, never of the click, so the
   *  same call draws a freshly rebuilt bar and repaints a live one. */
  function paintReactionBar(bar, map, key) {
    if (!bar || !bar.children) return null;
    const state = reactionState(map, key);
    for (let i = 0; i < state.length; i++) {
      const btn = bar.children[i];
      if (!btn || typeof btn.setAttribute !== "function") continue;
      btn.setAttribute("aria-pressed", String(state[i].pressed));
      btn.className =
        "sui-tl-react-btn sui-react-" +
        state[i].value +
        (state[i].pressed ? " sui-react-on" : "");
    }
    return state;
  }

  /** Build one row's reaction affordance. The bar holds NO state of its own:
   *  every draw goes through `paintReactionBar`, which re-reads the store —
   *  that is what makes the pressed state survive the sig-gated rebuild (new
   *  nodes) as well as an in-place repaint (same nodes). Glyph and label come
   *  from the allowlist table, never from the event or from storage. */
  function reactionBar(ev, map, onToggle) {
    const key = reactionKey(ev);
    const bar = el("span", "sui-tl-react");
    bar.setAttribute("role", "group");
    bar.setAttribute("aria-label", "Row reactions");
    for (const r of REACTION_SET) {
      const btn = el(
        "button",
        "sui-tl-react-btn sui-react-" + r.value,
        r.glyph,
      );
      btn.type = "button";
      btn.title = r.label;
      btn.setAttribute("aria-label", r.label);
      btn.setAttribute("aria-pressed", "false");
      btn.addEventListener("click", () => {
        if (typeof onToggle === "function") onToggle(key, r.value);
      });
      bar.appendChild(btn);
    }
    paintReactionBar(bar, map, key);
    return bar;
  }

  C["activity-feed"] = function (node) {
    const root = el("div", "sui-card sui-tone-default sui-feed");
    const chip = el("span", "sui-badge sui-tone-accent", "last wake —");
    const head = el("div", "sui-feed-head");
    head.appendChild(
      el("span", "sui-feed-title", String(node.title || "Fleet activity")),
    );
    head.appendChild(chip);
    // #317: tier-1 client-side filter, opt-in like the #316 export gate —
    // only `"searchable": true` grows the head a toolbar (text box + kind
    // dropdown + tone chips), so every spec that does not ask for it renders
    // exactly the head it rendered before (no wrapper, no controls, no
    // listener, and the render path below stays on the unfiltered identity
    // branch). The toolbar sits in the head, never in the timeline list: a
    // rebuild only replaces list children, so a re-render can neither steal
    // focus from a control in use nor re-fire a listener.
    // One filter object, three ANDed axes: `q` (text), `kind`, `tone`.
    const filter = { q: "", kind: "", tone: "" };
    let searchTimer = 0;
    if (node.searchable === true) {
      const tools = el("div", "sui-feed-tools");
      const search = el("input", "sui-feed-search");
      search.type = "search";
      search.placeholder = String(node.searchPlaceholder || "Filter events…");
      search.setAttribute(
        "aria-label",
        String(node.searchLabel || "Filter feed events"),
      );
      // Debounced: a burst of keystrokes costs one rebuild. Re-rendering
      // reuses the already rotation-merged window — the search never
      // refetches, so typing cannot generate gateway traffic.
      search.addEventListener("input", () => {
        if (searchTimer) clearTimeout(searchTimer);
        searchTimer = setTimeout(() => {
          searchTimer = 0;
          if (!search.isConnected) return; // panel left the page
          filter.q = search.value;
          render(rows);
        }, FEED_SEARCH_DEBOUNCE_MS);
      });
      tools.appendChild(search);

      // Kind dropdown: `.*` values select a family, anything else an exact
      // kind. A dropdown is a shortcut over `ev.kind`, not a whitelist — the
      // text box still reaches every kind.
      const kind = el("select", "sui-feed-kind");
      kind.setAttribute(
        "aria-label",
        String(node.kindLabel || "Filter by event kind"),
      );
      const anyKind = el(
        "option",
        "",
        String(node.anyKindLabel || "All kinds"),
      );
      anyKind.value = "";
      kind.appendChild(anyKind);
      for (const o of FEED_KIND_OPTIONS) {
        const opt = el("option", "", o.label);
        opt.value = o.value;
        kind.appendChild(opt);
      }
      kind.addEventListener("change", () => {
        filter.kind = String(kind.value || "");
        render(rows);
      });
      tools.appendChild(kind);

      // Tone chips: mutually exclusive, click the active one to clear it.
      // `aria-pressed` carries the state, so the chips stay keyboard-usable
      // and announced.
      const tones = el("div", "sui-feed-tones");
      const chips = [];
      for (const t of FEED_TONE_OPTIONS) {
        const chipBtn = el(
          "button",
          "sui-feed-tone sui-tone-" + t.value,
          t.label,
        );
        chipBtn.type = "button";
        chipBtn.setAttribute("aria-pressed", "false");
        chipBtn.addEventListener("click", () => {
          filter.tone = filter.tone === t.value ? "" : t.value;
          for (const c of chips)
            c.setAttribute(
              "aria-pressed",
              String(c === chipBtn && filter.tone === t.value),
            );
          render(rows);
        });
        chips.push(chipBtn);
        tones.appendChild(chipBtn);
      }
      tools.appendChild(tones);
      head.appendChild(tools);
    }
    // #318: opt-in like the #316 export gate and the #317 filter — only
    // `"reactions": true` grows rows a thumb pair, so every spec that does
    // not ask for it draws exactly the rows it drew before (no wrapper, no
    // listener, no storage read).
    // The store is read ONCE here and repainted per draw; it is deliberately
    // NOT part of the rebuild signature, because a click does not change the
    // visible set — it repaints the drawn bars in place (`repaintReactions`)
    // and a rebuild (which the sig still gates) re-reads the same store.
    const reactionsOn = node.reactions === true;
    let reactions = reactionsOn
      ? loadReactions(feedStorage(), REACTION_NS)
      : {};
    // Last-write-wins across tabs: the browser fires `storage` only in the
    // OTHER tabs of the origin, so a click elsewhere becomes visible here
    // without waiting for a rebuild (the sig is unchanged — repaint only).
    if (reactionsOn) {
      window.addEventListener("storage", (e) => {
        if (e && e.key && e.key !== REACTION_NS) return;
        reactions = loadReactions(feedStorage(), REACTION_NS);
        repaintReactions();
      });
    }
    root.appendChild(head);
    const list = el("div", "sui-timeline");
    list.appendChild(el("div", "sui-tl-empty", "loading…"));
    root.appendChild(list);

    let lastMail = {}; // correlation_id → seen
    let lastSig = null; // visible set + filter + hidden count — gates rebuilds
    // #318: every drawn reaction bar and the key it was drawn for. A rebuild
    // replaces the list children (and refills this from scratch), so the
    // array never outlives the nodes it points at; a click repaints through
    // it, which is why a sig-skipped render still shows the new state.
    let bars = [];
    function repaintReactions() {
      if (!reactionsOn) return;
      for (const b of bars) paintReactionBar(b.bar, reactions, b.key);
    }
    function onReact(key, value) {
      // toggle → persist → repaint. `toggleReaction` returns a new map, so
      // the previous one is never mutated; the store keeps last-write-wins
      // semantics for this origin. With no usable localStorage the map still
      // lives for this page view (`saveReactions` just reports false).
      reactions = toggleReaction(reactions, key, value);
      saveReactions(feedStorage(), REACTION_NS, reactions);
      repaintReactions();
    }
    function render(rows) {
      // #317: filter first, cap second. `evs` is what the operator sees and
      // what the sig describes; `win` is the unfiltered window the chip and
      // the mailbox-delivered dispatch read, so a filter can never silence a
      // panel refresh or make the wake chip read "no wake seen".
      const evs = feedView(rows, filter);
      const win = feedFilterActive(filter) ? feedView(rows, "") : evs;
      // Rows the active filter removed from the drawn window — the number
      // the empty state reports. It belongs in the signature: a filter that
      // hides EVERY row pins the visible count at 0 and the newest ts at "",
      // so without it a growing window never changed the sig and the "n rows
      // hidden" line stayed stale.
      const hidden = win.length - evs.length;
      // The "Ns ago" chip must tick every poll even when nothing happened,
      // but the timeline rebuild and the mailbox-delivered dispatch only
      // fire when the visible set, the filter or the hidden count changed.
      const sig = feedSig(evs, filter, hidden);
      if (sig !== lastSig) {
        lastSig = sig;
        while (list.firstChild) list.removeChild(list.firstChild);
        // #318: the old bars die with the old children — the rebuild refills
        // this from the store, one entry per drawn row.
        bars = [];
        if (!evs.length) {
          // A filter that hides everything must say so: the "no events yet"
          // empty text would be a lie about the feed, not about the filter.
          // `feedEmptyText` owns the wording (and is unit-tested); the line
          // is fixed text or the spec's own `emptyText` set through
          // textContent — the query is never echoed into the DOM.
          list.appendChild(
            el(
              "div",
              "sui-tl-empty",
              feedEmptyText(evs.length, hidden, node.emptyText),
            ),
          );
        }
        const mailIds = {};
        for (const ev of win) {
          if (ev.kind === "mailbox.delivered" && ev.correlation_id)
            mailIds[ev.correlation_id] = true;
        }
        for (const ev of evs) {
          const tone = feedTone(ev);
          const row = el("div", "sui-tl-item");
          row.appendChild(el("span", "sui-tl-dot sui-tone-" + tone));
          const body = el("div", "sui-tl-body");
          const line = el("div", "sui-tl-line");
          line.appendChild(el("span", "sui-tl-time", feedTime(ev.ts)));
          line.appendChild(
            el(
              "span",
              "sui-badge sui-tone-" + tone,
              String(ev.kind || "event"),
            ),
          );
          const trust = feedTrustBadge(ev);
          if (trust) {
            const badge = el("span", "sui-badge sui-tone-" + tone, trust.icon);
            badge.title = trust.tooltip;
            line.appendChild(badge);
          }
          if (ev.node)
            line.appendChild(el("span", "sui-tl-node", nodeBadge(ev.node)));
          body.appendChild(line);
          body.appendChild(
            el("div", "sui-tl-summary", substInline(feedSummary(ev), ev)),
          );
          row.appendChild(body);
          if (reactionsOn) {
            // Built from the store, not from the event: a rebuild after a
            // rotation, a filter change or a new row draws the pressed state
            // that localStorage holds, never a blank affordance.
            const bar = reactionBar(ev, reactions, onReact);
            bars.push({ bar, key: reactionKey(ev) });
            row.appendChild(bar);
          }
          list.appendChild(row);
        }
        // DOM cap: evs is filtered then sliced to FEED_MAX_ROWS before
        // appending, so the drawn list stays bounded whatever the query.
        const fresh = Object.keys(mailIds).filter((id) => !lastMail[id]);
        lastMail = mailIds;
        if (fresh.length) {
          try {
            document.dispatchEvent(
              new CustomEvent("kervan:mailbox-delivered", {
                detail: { ids: fresh },
              }),
            );
          } catch {
            /* no CustomEvent — the panel's own timer still refreshes */
          }
        }
      }
      let latestWake = null;
      for (const ev of win) {
        if (
          ev.kind === "session.wake" &&
          (!latestWake || String(ev.ts) > String(latestWake.ts))
        )
          latestWake = ev;
      }
      const age = latestWake ? wakeAge(latestWake.ts) : null;
      chip.textContent = age ? "last wake " + age : "no wake seen";
    }

    let iv = 0;
    let rows = []; // rotation-merged view window (oldest first)
    function poll() {
      // Stop when detached (re-render replaces the node) — no leaked timers.
      if (!root.isConnected) {
        if (iv) clearInterval(iv);
        iv = 0;
        return;
      }
      dataRequest({ action: "data", path: FEED_PATH, tail: FEED_MAX_ROWS })
        .then((res) => {
          // Rotation merge (#159): union the fresh body with the previous
          // window so visible history survives the log rolling over.
          rows = mergeFeedRows(
            rows,
            res && res.body !== undefined ? res.body : res,
            FEED_MAX_ROWS,
          );
          render(rows);
        })
        .catch(() => {
          lastSig = null; // force a rebuild once the feed answers again
          bars = []; // the error line replaced every row (and its bar)
          while (list.firstChild) list.removeChild(list.firstChild);
          list.appendChild(
            el("div", "sui-tl-empty", "Event feed unavailable."),
          );
        });
    }
    poll();
    iv = setInterval(poll, FEED_POLL_MS);
    return root;
  };

  // ── telemetry: per-run tokens/cost live view (24C) ───────────
  // Same rotating event feed (tail=200, same 5s cadence + detached
  // clear), filtered to task.completed + dispatch.remote rows. Three row
  // shapes:
  //   • team rollup: agent === "team-rollup", extras carry agents /
  //     tokens_total / cost_usd / duration_ms / rollup / success and
  //     agents_detail — rendered as a grouped header row with per-agent
  //     child rows underneath (agents_detail is authoritative).
  //   • standalone per-agent: extras carry tokens_in / tokens_out /
  //     cost_usd / duration_ms / turns / model (ok:false on failure).
  //   • dispatch.remote: the dispatcher-side record of a mesh sub-agent —
  //     node identity (8-char badge), peer alias, ok / cost_usd /
  //     duration_ms, plus burn extras (tokens_in / tokens_out /
  //     tool_calls) once the mesh emitter ships them — rendered only
  //     when present.
  //   • fixture.run.end: scheduled fixture spend (tokens_used / cost_usd /
  //     duration_ms / ok / summary) — a separate spend GROUP with its own
  //     totals, never mixed into the agent task rollups (#162 item 7).
  // In feed order (newest first) a rollup is OLDER than its agents, so its
  // children are the standalone lines following it in the list; with
  // agents_detail those same-agent lines are duplicates and are skipped,
  // while lines with unknown agents (older feed eras) render bare.
  // Standalone lines newer than every rollup are in-flight runs → bare.
  // Token bars scale against the max in the current view.
  const TELEMETRY_PATH = FEED_PATH;
  const TELEMETRY_POLL_MS = FEED_POLL_MS;
  const TELEMETRY_MAX_ROWS = FEED_MAX_ROWS;

  /** Pure: bar width % for tokens vs the max in the current view. */
  function telemetryBar(tokens, max) {
    const t = Math.max(0, Number(tokens) || 0);
    const m = Math.max(0, Number(max) || 0);
    if (m <= 0 || t <= 0) return 0;
    return Math.min(100, Math.max(2, Math.round((t / m) * 100)));
  }

  function teleTime(ts) {
    const d = new Date(ts);
    if (isNaN(d.getTime())) return String(ts || "—");
    const p = (x) => String(x).padStart(2, "0");
    return p(d.getHours()) + ":" + p(d.getMinutes()) + ":" + p(d.getSeconds());
  }

  function teleCost(v) {
    const n = Number(v);
    return "$" + (isFinite(n) ? n.toFixed(4) : "0.0000");
  }

  function teleDuration(ms) {
    const n = Number(ms);
    if (!isFinite(n) || n < 0) return "—";
    if (n < 1000) return Math.round(n) + "ms";
    const s = n / 1000;
    if (s < 60) return Math.round(s * 10) / 10 + "s";
    const m = Math.floor(s / 60);
    return m + "m" + Math.round(s - m * 60) + "s";
  }

  /** Agent ids truncate at 24 chars so long dispatcher ids fit. */
  function teleTrunc(s) {
    const v = String(s ?? "—");
    return v.length > 24 ? v.slice(0, 23) + "…" : v;
  }

  /** Normalize a task.completed, dispatch.remote, or fixture.run.end event
   *  into a display row (or null). dispatch.remote rows carry the executing
   *  node identity as an 8-char badge (same slice as the activity feed) and
   *  render burn extras — tokens_in / tokens_out / tool_calls — only when
   *  present. fixture.run.end rows are the fixture spend group (#162 item 7):
   *  isFixture set, isRollup never, plus the run id parsed out of the reason
   *  (`runId`) — how teleGroup recognises that run's two task-side copies. */
  function teleRow(ev) {
    if (!ev || typeof ev !== "object") return null;
    const kind = ev.kind;
    if (
      kind !== "task.completed" &&
      kind !== "dispatch.remote" &&
      kind !== "fixture.run.end"
    )
      return null;
    // extras may arrive as a nested object (24C backend) or merged flat
    // into the record (the JSONL feed emitter's shape).
    const ex = ev.extras && typeof ev.extras === "object" ? ev.extras : ev;
    if (kind === "fixture.run.end") {
      // The emitter folds the fixture id into the reason text:
      // "fixture '<id>' run <run_id>" (engine/fixture/engine/mod.rs). The run
      // id is kept too: it is the id of the one-agent wrapper team the fixture
      // dispatcher executes, so teleGroup can fold that run's task-side
      // duplicates back into this spend group.
      const m = /fixture '([^']+)' run (\S+)$/.exec(
        String(ex.reason ?? ev.reason ?? ""),
      );
      return {
        ts: ev.ts,
        agent: m ? m[1] : "fixture",
        runId: m ? m[2] : "",
        isRollup: false,
        isFixture: true,
        detail: null,
        tokens: Number(ex.tokens_used) || 0,
        // #316: teleRow coerces a missing count to 0 because the panel's
        // token bar needs a number; the flag keeps the difference so the
        // export can leave the cell empty instead of inventing a zero.
        tokensKnown: isFinite(Number(ex.tokens_used)) && ex.tokens_used != null,
        failed: ex.ok === false,
        node: ev.node ? nodeBadge(ev.node) : "",
        toolCalls: null,
        model: "",
        cost: Number(ex.cost_usd),
        ms: Number(ex.duration_ms),
        turns: 0,
        success: undefined,
        agents: 0,
        summary: String(ex.summary ?? ""),
      };
    }
    const agent = String(ev.agent ?? ex.agent ?? ex.alias ?? "?");
    const detail = Array.isArray(ex.agents_detail) ? ex.agents_detail : null;
    const isRollup = agent === "team-rollup" || !!ex.rollup || !!detail;
    // Rollups aggregate to tokens_total; agents_detail rows carry a flat
    // `tokens`; standalone per-agent and dispatch.remote lines carry only
    // the in/out split.
    const inOut = (Number(ex.tokens_in) || 0) + (Number(ex.tokens_out) || 0);
    const tokens = isRollup
      ? Number(ex.tokens_total) || 0
      : Number(ex.tokens ?? inOut) || 0;
    // #316: `tokens` is always a number (the panel's bar label needs one);
    // tokensKnown says whether the emitter actually sent a count, so the
    // export can write an empty cell instead of a fabricated zero.
    const tokensKnown = isRollup
      ? isFinite(Number(ex.tokens_total)) && ex.tokens_total != null
      : isFinite(Number(tokens)) &&
        (ex.tokens != null || ex.tokens_in != null || ex.tokens_out != null);
    const failed = ex.ok === false || String(ex.status ?? "") === "failed";
    return {
      ts: ev.ts,
      agent,
      runId: "", // fixture runs only; see the fixture.run.end branch above
      isRollup,
      isFixture: false,
      detail,
      tokens,
      tokensKnown,
      failed,
      node: ev.node ? nodeBadge(ev.node) : "",
      toolCalls: ex.tool_calls == null ? null : Number(ex.tool_calls) || 0,
      model: String(ex.model ?? ""),
      cost: Number(ex.cost_usd),
      ms: Number(ex.duration_ms),
      turns: Number(ex.turns),
      success: ex.success,
      agents: Number(ex.agents) || (detail ? detail.length : 0),
      summary: "",
    };
  }

  /** Pure: group newest-first rows into display descriptors.
   *  Returns [{kind:"rollup"|"agent", row}]. A rollup's children are its
   *  agents_detail when present — same-agent standalone lines between it
   *  and the next (older) rollup are duplicates and get skipped, while
   *  unknown-agent lines render bare. Without agents_detail the fallback
   *  children are exactly those following standalone lines. Lines newer
   *  than every rollup are in-flight runs and render bare. Fixture rows
   *  (isFixture) are a separate spend group — the renderer draws them
   *  outside this grouping, so they are skipped here — and so are the two
   *  task-side copies of the SAME run (its sole agent's line and the wrapper
   *  team's rollup), which would otherwise spend it twice more. Then they
   *  must never be claimed as rollup children (#162 item 7). */
  function teleGroup(evs) {
    const out = [];
    // A fixture run is drawn ONCE, by its own spend group. It executes as a
    // one-agent AgentTeam whose sole agent id IS the run id, so its spend also
    // reaches the feed as that agent's line and as the wrapper's rollup —
    // three lines, one run. Fold both task-side copies out.
    const fxRunIds = new Set();
    evs.forEach((r) => {
      if (r.isFixture && r.runId) fxRunIds.add(String(r.runId));
    });
    let i = 0;
    while (i < evs.length) {
      const r = evs[i];
      if (r.isFixture) {
        i++;
        continue;
      }
      // A node-badged row (dispatch.remote) is a peer's attribution of a
      // different execution, never a duplicate of the local run.end.
      if (!r.isRollup && !r.node && fxRunIds.has(String(r.agent))) {
        i++;
        continue;
      }
      if (
        r.isRollup &&
        r.detail &&
        r.detail.length &&
        r.detail.every((d) => fxRunIds.has(String(d.agent ?? d.id)))
      ) {
        // Fixture wrapper team: drop the rollup, then attribute whatever else
        // sits in this stretch exactly as the no-detail branch below does (an
        // unrelated OLDER in-flight line must still be drawn).
        const childIds = new Set(r.detail.map((d) => String(d.agent ?? d.id)));
        i++;
        while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
          if (!childIds.has(String(evs[i].agent)))
            out.push({ kind: "agent", row: evs[i] });
          i++;
        }
        continue;
      }
      if (!r.isRollup) {
        out.push({ kind: "agent", row: r });
        i++;
        continue;
      }
      out.push({ kind: "rollup", row: r });
      if (r.detail && r.detail.length) {
        r.detail.forEach((d) => {
          const c = teleRow({
            kind: "task.completed",
            agent: d.agent ?? d.id,
            extras: d,
          });
          if (c) out.push({ kind: "agent", row: c });
        });
        const childIds = new Set(r.detail.map((d) => String(d.agent ?? d.id)));
        i++;
        while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
          if (!childIds.has(String(evs[i].agent)))
            out.push({ kind: "agent", row: evs[i] });
          i++;
        }
      } else {
        i++;
        while (i < evs.length && !evs[i].isRollup && !evs[i].isFixture) {
          out.push({ kind: "agent", row: evs[i] });
          i++;
        }
      }
    }
    return out;
  }

  /** Horizontal token bar (width % of view max) + numeric label. */
  function teleBarRow(tokens, max) {
    const wrap = el("div", "sui-progress");
    wrap.style.flexDirection = "row";
    wrap.style.alignItems = "center";
    wrap.style.gap = "6px";
    const bar = el("div", "sui-progress-bar");
    bar.style.flex = "1";
    const fill = el("div", "sui-progress-fill sui-tone-accent");
    fill.style.width = telemetryBar(tokens, max) + "%";
    bar.appendChild(fill);
    wrap.appendChild(bar);
    wrap.appendChild(el("span", "sui-tl-when", String(Number(tokens) || 0)));
    return wrap;
  }

  /** Per-agent line: agent (≤24ch), node badge, model, turns, tool calls,
   *  cost, duration. */
  function teleAgentRow(r, max) {
    const row = el("div", "sui-tl-row");
    row.appendChild(
      el("span", "sui-tl-dot " + (r.failed ? "sui-tone-error" : "sui-tone-ok")),
    );
    const body = el("div", "sui-tl-body");
    const head = el("div", "sui-tl-head");
    head.appendChild(el("span", "sui-tl-title", teleTrunc(r.agent)));
    if (r.node) head.appendChild(el("span", "sui-tl-node", r.node));
    if (r.failed)
      head.appendChild(el("span", "sui-badge sui-tone-error", "failed"));
    if (r.model) head.appendChild(el("span", "sui-tl-when", r.model));
    if (r.turns > 0)
      head.appendChild(el("span", "sui-tl-when", r.turns + " turns"));
    if (r.toolCalls !== null)
      head.appendChild(
        el(
          "span",
          "sui-tl-when",
          r.toolCalls + (r.toolCalls === 1 ? " tool" : " tools"),
        ),
      );
    head.appendChild(el("span", "sui-tl-when", teleCost(r.cost)));
    head.appendChild(el("span", "sui-tl-when", teleDuration(r.ms)));
    body.appendChild(head);
    body.appendChild(teleBarRow(r.tokens, max));
    row.appendChild(body);
    return row;
  }

  /** Grouped header: team-rollup badge + totals + token bar. */
  function teleRollupRow(r, max) {
    const row = el("div", "sui-tl-row");
    row.appendChild(el("span", "sui-tl-dot sui-tone-accent"));
    const body = el("div", "sui-tl-body");
    const head = el("div", "sui-tl-head");
    head.appendChild(el("span", "sui-tl-title", "team rollup"));
    head.appendChild(
      el("span", "sui-badge sui-tone-accent", (r.agents || "?") + " agents"),
    );
    head.appendChild(el("span", "sui-tl-when", teleTime(r.ts)));
    head.appendChild(el("span", "sui-tl-when", teleCost(r.cost)));
    head.appendChild(el("span", "sui-tl-when", teleDuration(r.ms)));
    if (r.success === false)
      head.appendChild(el("span", "sui-badge sui-tone-error", "failed"));
    body.appendChild(head);
    body.appendChild(teleBarRow(r.tokens, max));
    row.appendChild(body);
    return row;
  }

  /** Pure: fixture spend group totals over the fixture rows in view —
   *  the group's own numbers, kept apart from the agent task rollups. */
  function teleFixtureTotals(rows) {
    let tokens = 0;
    let cost = 0;
    (Array.isArray(rows) ? rows : []).forEach((r) => {
      tokens += Number(r && r.tokens) || 0;
      cost += Number(r && r.cost) || 0;
    });
    const runs = Array.isArray(rows) ? rows.length : 0;
    return { runs, tokens, cost };
  }

  /** Fixture run line: fixture id, verdict, when, cost, duration, summary
   *  + token bar. Visually a sibling of the agent lines, but only ever
   *  rendered inside the fixture group. */
  function teleFixtureRow(r, max) {
    const row = el("div", "sui-tl-row");
    row.appendChild(
      el("span", "sui-tl-dot " + (r.failed ? "sui-tone-error" : "sui-tone-ok")),
    );
    const body = el("div", "sui-tl-body");
    const head = el("div", "sui-tl-head");
    head.appendChild(el("span", "sui-tl-title", teleTrunc(r.agent)));
    head.appendChild(el("span", "sui-badge sui-tone-info", "fixture"));
    if (r.failed)
      head.appendChild(el("span", "sui-badge sui-tone-error", "failed"));
    head.appendChild(el("span", "sui-tl-when", teleTime(r.ts)));
    head.appendChild(el("span", "sui-tl-when", teleCost(r.cost)));
    head.appendChild(el("span", "sui-tl-when", teleDuration(r.ms)));
    body.appendChild(head);
    if (r.summary) body.appendChild(el("div", "sui-tl-detail", r.summary));
    body.appendChild(teleBarRow(r.tokens, max));
    row.appendChild(body);
    return row;
  }

  /** Fixture spend group assembly (#182): cap the run rows FIRST, then
   *  prepend the totals header — slicing after the unshift would cost one
   *  run its slot exactly at the cap. Pure over row objects + the DOM
   *  builders so the ordering contract stays pinned: the header is always
   *  present when any fixture row exists (rendered before the rows), at
   *  most `cap` run rows follow it, and the totals are computed over ALL
   *  rows in view, capped or not. */
  function teleFixtureGroup(fixtures, max, cap) {
    if (!Array.isArray(fixtures) || !fixtures.length)
      return { header: null, rows: [] };
    return {
      header: teleFixtureHeader(teleFixtureTotals(fixtures)),
      rows: fixtures.slice(0, cap).map((r) => teleFixtureRow(r, max)),
    };
  }

  /** "N runs" chip: completed runs are the grouped rollup headers, never raw
   *  rollup lines (a fixture wrapper team's is folded) nor per-agent lines. */
  function teleRunCount(groups) {
    const list = Array.isArray(groups) ? groups : [];
    return list.filter((g) => g && g.kind === "rollup").length;
  }

  /** Fixture group header: its own totals (runs / cost / tokens). */
  function teleFixtureHeader(totals) {
    const row = el("div", "sui-tl-row");
    row.appendChild(el("span", "sui-tl-dot sui-tone-info"));
    const body = el("div", "sui-tl-body");
    const head = el("div", "sui-tl-head");
    head.appendChild(el("span", "sui-badge sui-tone-info", "fixture runs"));
    head.appendChild(
      el(
        "span",
        "sui-tl-when",
        totals.runs + (totals.runs === 1 ? " run" : " runs"),
      ),
    );
    head.appendChild(el("span", "sui-tl-when", teleCost(totals.cost)));
    head.appendChild(el("span", "sui-tl-when", totals.tokens + " tok"));
    body.appendChild(head);
    row.appendChild(body);
    return row;
  }

  /** #316: column model for the telemetry CSV/markdown export. Fixed, so
   *  a download from two different panels lines up in a spreadsheet. */
  const TELE_EXPORT_COLUMNS = [
    { label: "Time" },
    { label: "Agent" },
    { label: "Kind" },
    { label: "Status" },
    { label: "Tokens" },
    { label: "Cost USD" },
    { label: "Duration ms" },
    { label: "Turns" },
    { label: "Model" },
    { label: "Node" },
    { label: "Summary" },
  ];

  /** #316: Status cell, decided by the renderer's own predicate. Agent and
   *  fixture lines fail on `failed` (ok:false / status:"failed"); rollup
   *  headers fail on `success === false` (they carry no ok flag). Reading
   *  the same fields the badges read is what keeps the file reconcilable
   *  with the panel: a rollup that renders a "failed" badge must not export
   *  as "ok". */
  function teleExportStatus(r) {
    return r.failed || r.success === false ? "failed" : "ok";
  }

  /** Pure: one teleRow model row → one export record (cells in
   *  TELE_EXPORT_COLUMNS order). Money, duration and turn counts stay plain
   *  dot-decimal numbers so a spreadsheet can sum them; a value the emitter
   *  never sent is an empty cell, never a fabricated zero — including the
   *  token count, which the panel's bar coerces to 0 only because a bar
   *  label cannot be blank (`tokensKnown` records what actually arrived). */
  function teleExportRow(r) {
    const row = r || {};
    return [
      String(row.ts == null ? "" : row.ts),
      String(row.agent == null ? "" : row.agent),
      row.isFixture ? "fixture" : row.isRollup ? "rollup" : "agent",
      teleExportStatus(row),
      row.tokensKnown === false ? "" : String(Number(row.tokens) || 0),
      isFinite(row.cost) ? row.cost.toFixed(4) : "",
      isFinite(row.ms) ? String(Math.round(row.ms)) : "",
      Number(row.turns) ? String(Number(row.turns)) : "",
      String(row.model || ""),
      String(row.node || ""),
      String(row.summary || ""),
    ];
  }

  /** #316: marker row emitted when the panel's DOM cap hides rows. The
   *  export is never truncated — it always carries every row in the view
   *  window — but a file that silently out-runs the panel would be an
   *  accounting surprise, so the last line says how many rows the panel
   *  could not draw. */
  function teleHiddenRow(hidden) {
    return [
      "",
      "",
      "hidden",
      "",
      "",
      "",
      "",
      "",
      "",
      "",
      "… " + hidden + " rows hidden (DOM cap)",
    ];
  }

  /** Pure: the teleRow model (newest first) → export rows, in exactly the
   *  order the panel draws them — the same `teleGroup(evs)` descriptors the
   *  renderer walks (rollup headers each followed by their agents_detail
   *  children, standalone lines bare, same-agent duplicates skipped), then
   *  the fixture spend group below them. That is why per-agent token/cost
   *  rows appear in the file at all: they are synthesised by teleGroup, not
   *  present in the raw event array.
   *
   *  `cap` is the panel's DOM cap (default TELEMETRY_MAX_ROWS, passed by
   *  render()): when it hides rows, a final marker row says so. The data
   *  itself is never truncated. */
  function teleExportRows(evs, cap) {
    const list = (Array.isArray(evs) ? evs : []).filter(Boolean);
    const limit = Number(cap) > 0 ? Number(cap) : TELEMETRY_MAX_ROWS;
    const groups = teleGroup(list);
    // Fixture rows are drawn outside the task grouping (#162 item 7), as a
    // separate spend group after it — so they land last here too.
    const fixtures = list.filter((r) => r.isFixture);
    const out = groups
      .map((g) => g.row)
      .concat(fixtures)
      .map(teleExportRow);
    const hidden =
      Math.max(0, groups.length - limit) + Math.max(0, fixtures.length - limit);
    if (hidden) out.push(teleHiddenRow(hidden));
    return out;
  }

  C["telemetry"] = function (node) {
    const root = el("div", "sui-card sui-tone-default sui-feed");
    const chip = el("span", "sui-badge sui-tone-info", "— runs");
    const head = el("div", "sui-feed-head");
    head.appendChild(
      el("span", "sui-feed-title", String(node.title || "Run telemetry")),
    );
    head.appendChild(chip);
    // #316: opt-in. Without `"export": true` in the spec the head is just
    // the title and the run chip — exactly what it rendered before the
    // feature existed. With it, the bar serializes exportState, which
    // render() refreshes from the same model it draws.
    const formats = exportFormats(node);
    const exportState = { columns: TELE_EXPORT_COLUMNS, rows: [] };
    if (formats.length)
      head.appendChild(exportBar("telemetry", formats, () => exportState));
    root.appendChild(head);
    const list = el("div", "sui-timeline");
    list.appendChild(el("div", "sui-tl-empty", "loading…"));
    root.appendChild(list);

    function render(rows) {
      while (list.firstChild) list.removeChild(list.firstChild);
      // newest first; task.completed + dispatch.remote + fixture.run.end
      // rows only.
      const evs = (Array.isArray(rows) ? rows : [])
        .slice(-TELEMETRY_MAX_ROWS)
        .reverse()
        .map(teleRow)
        .filter(Boolean);
      // #316: the export is built from this exact array through the same
      // grouping the rows below are drawn from (teleGroup + the fixture
      // group), so per-agent children and rollup numbers land in the file
      // as they appear on screen. Refreshed before the early return so an
      // empty view still exports the header row.
      exportState.rows = teleExportRows(evs, TELEMETRY_MAX_ROWS);
      if (!evs.length) {
        list.appendChild(
          el("div", "sui-tl-empty", String(node.emptyText || "no runs yet")),
        );
        chip.textContent = "0 runs";
        return;
      }
      // Token bars scale against the max in the current view.
      let max = 0;
      evs.forEach((r) => {
        if (r.tokens > max) max = r.tokens;
      });
      // Group: rollup headers with their agent children; in-flight runs
      // bare. Fixture runs draw as their own spend group below the task
      // groups, with their own totals — never inside the task rollups.
      const groups = teleGroup(evs);
      const dom = groups.map((g) =>
        g.kind === "rollup"
          ? teleRollupRow(g.row, max)
          : teleAgentRow(g.row, max),
      );
      const fixtures = evs.filter((r) => r.isFixture);
      const fixtureGroup = teleFixtureGroup(fixtures, max, TELEMETRY_MAX_ROWS);
      // DOM caps per group: events are sliced to TELEMETRY_MAX_ROWS
      // already; cap again in case agents_detail inflates the child count
      // — and cap the fixture group independently, so a task-heavy window
      // cannot push fixture spend out of view (the #162 bug in reverse).
      dom.slice(0, TELEMETRY_MAX_ROWS).forEach((n) => list.appendChild(n));
      if (fixtureGroup.header) list.appendChild(fixtureGroup.header);
      fixtureGroup.rows.forEach((n) => list.appendChild(n));
      // Completed runs = grouped rollup headers; per-agent lines are their
      // children, and a fixture wrapper team's folded rollup is not a task
      // run (its spend is counted in the fixture group's own header).
      const runs = teleRunCount(groups);
      chip.textContent = runs + (runs === 1 ? " run" : " runs");
    }

    let iv = 0;
    let rows = []; // rotation-merged view window (oldest first)
    function poll() {
      // Stop when detached (re-render replaces the node) — no leaked timers.
      if (!root.isConnected) {
        if (iv) clearInterval(iv);
        iv = 0;
        return;
      }
      dataRequest({
        action: "data",
        path: TELEMETRY_PATH,
        tail: TELEMETRY_MAX_ROWS,
      })
        .then((res) => {
          // Rotation merge (issue #182, mirrors the feed panel's #159
          // fix): this panel polls the same rotating feed — without the
          // merge, task/fixture spend history resets at every 1 MB
          // rollover.
          rows = mergeFeedRows(
            rows,
            res && res.body !== undefined ? res.body : res,
            TELEMETRY_MAX_ROWS,
          );
          render(rows);
        })
        .catch(() => {
          while (list.firstChild) list.removeChild(list.firstChild);
          exportState.rows = []; // an unavailable panel exports nothing
          list.appendChild(el("div", "sui-tl-empty", "Telemetry unavailable."));
        });
    }
    poll();
    iv = setInterval(poll, TELEMETRY_POLL_MS);
    return root;
  };

  function renderNode(node) {
    if (!node || typeof node !== "object")
      return document.createTextNode(String(node ?? ""));
    const fn = C[node.type];
    if (!fn) return el("div", "sui-unknown", "unknown component: " + node.type);
    try {
      return fn(node);
    } catch (e) {
      return el("div", "sui-unknown", "render error: " + e.message);
    }
  }

  function renderSpec(spec, ctx) {
    let tree = spec;
    if (spec && spec.elements && spec.root != null) tree = flatToTree(spec);
    if (!tree || typeof tree !== "object")
      return el("div", "sui-unknown", "invalid smartui spec");
    const effective =
      ctx && Object.keys(ctx).length ? subst(clone(tree), ctx) : tree;
    const root = el("div", "sui-root");
    // A bare children list renders each entry; a typed node (e.g. a root
    // card) renders itself — its component draws the children.
    const nodes = Array.isArray(effective)
      ? effective
      : effective.type
        ? [effective]
        : effective.children || [effective];
    nodes.forEach((n) => root.appendChild(renderNode(n)));
    return root;
  }

  // ── Live hydration ───────────────────────────────────────────
  async function hydrateSpec(spec, pre) {
    const holder = el("div", "sui-root sui-live");
    holder.appendChild(el("div", "sui-shimmer", "connecting live data…"));
    pre.replaceWith(holder);
    const entry = { spec, holder };
    const decls = spec.data || {};
    await Promise.all(
      Object.keys(decls).map(async (name) => {
        const rawPath = String((decls[name] || {}).path ?? "");
        let ds = datasets.get(rawPath);
        if (!ds) {
          ds = { resolved: rawPath, value: undefined, specs: new Set() };
          datasets.set(rawPath, ds);
        }
        ds.specs.add(entry);
        try {
          const res = await dataRequest({ action: "data", path: rawPath });
          ds.resolved = res.path || rawPath;
          ds.value = res.body;
        } catch (err) {
          ds.value = { __error: String((err && err.message) || err) };
        }
      }),
    );
    if (!holder.isConnected) return; // message was removed
    holder.innerHTML = "";
    holder.appendChild(renderSpec(spec, buildCtx(spec)));
  }

  // ── entry: find ```smartui fences and replace them ───────────
  function render(container) {
    if (!container) return;
    const blocks = container.querySelectorAll("pre code.language-smartui");
    blocks.forEach((code) => {
      const pre = code.parentElement;
      if (pre.dataset.suiDone) return;
      let spec;
      try {
        spec = JSON.parse(code.textContent);
      } catch (e) {
        pre.dataset.suiDone = "error";
        const badge = el(
          "span",
          "lang-badge sui-err-badge",
          "smartui ✕ JSON error",
        );
        pre.appendChild(badge);
        return;
      }
      pre.dataset.suiDone = "1";
      if (spec && spec.data && Object.keys(spec.data).length)
        hydrateSpec(spec, pre);
      else pre.replaceWith(renderSpec(spec));
    });
  }

  window.SmartUI = {
    render,
    flatToTree,
    renderSpec,
    send: (p) =>
      window.dispatchEvent(new CustomEvent("smartui:send", { detail: p })),
    // Pure helpers: no DOM, node-testable via the stub-window harness
    // (see src/smartuiTelemetry.test.ts, src/smartuiFeed.test.ts).
    feedTone,
    feedTrustBadge,
    nodeBadge,
    teleRunCount,
    mergeFeedRows,
    // #317: tier-1 client-side feed filter — the three ANDed predicates
    // (text / kind / tone), the view pipeline (filter → cap → newest-first),
    // the rebuild signature that carries the normalised filter and the hidden
    // count, and the empty-state wording.
    feedMatch,
    feedKindMatch,
    feedToneMatch,
    feedFilterState,
    feedFilterActive,
    feedPass,
    feedFilter,
    feedView,
    feedEmptyText,
    feedSig,
    feedKindOptions: FEED_KIND_OPTIONS,
    feedToneOptions: FEED_TONE_OPTIONS,
    // #318: tier-1 feed reactions — the storage-injected helpers (load /
    // toggle / save), the per-event storage key (`feedKey`'s identity, kept
    // as its own name), the allowlist, and the draw model both the row loop
    // and the tests build bars from.
    reactionKey,
    loadReactions,
    toggleReaction,
    saveReactions,
    reactionValue,
    reactionState,
    reactionBar,
    paintReactionBar,
    reactionSet: REACTION_SET,
    reactionNamespace: REACTION_NS,
    partitionLiveForms,
    telemetryBar,
    teleRow,
    teleGroup,
    teleFixtureTotals,
    teleFixtureGroup,
    teleTime,
    teleCost,
    teleDuration,
    teleTrunc,
    // #316: client-side export — pure serializers, the opt-in gate, the
    // clipboard path and the Blob download.
    toCsv,
    csvText,
    toMarkdown,
    copyText,
    exportFormats,
    downloadText,
    exportFilename,
    teleExportRow,
    teleExportRows,
    teleExportColumns: TELE_EXPORT_COLUMNS,
    formSubmitPayload,
    formFeedbackNext,
  };
})();
