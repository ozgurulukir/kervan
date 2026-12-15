/**
 * Diff preview panel (#1160 — extracted from toolCards.js so the card file
 * keeps its line budget; same sibling-bundle shape as graphVisualizer.js).
 * Since #1164 it also hosts the card's diff gate (`looksLikeDiff` /
 * `diffSummary`) — the same hunk-aware counting the sections below use.
 *
 * A unified diff is read per file, so each `diff --git` chunk becomes a
 * collapsible `<details>` section headed by its filename and a
 * `+N −M · K hunks` summary; the first real file section starts open.
 * Copy still yields the raw unified diff text.
 */
(function () {
  "use strict";

  // Per-file sections of a unified diff: +/− counted only inside hunks, so
  // `+++` file markers and `++`-prefixed content lines are not miscounted.
  // Lines before the first header (a `git log -p` preamble) form a
  // headerless section.
  function diffFileSections(diffText) {
    const secs = [];
    let cur = null;
    const blank = () => ({
      header: "",
      path: "",
      lines: [],
      add: 0,
      del: 0,
      hunks: 0,
      inHunk: false,
    });
    const all = diffText.split("\n");
    let sawGitHeader = false;
    for (let idx = 0; idx < all.length; idx++) {
      const raw = all[idx];
      const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
      // A headerless `diff -u` boundary (#1165 round-2): a `--- ` line
      // followed by `+++ ` starts a new file section — but only with the
      // lookahead, so a deleted content line starting `-- ` inside a hunk
      // (which renders as `--- ...`) is not mistaken for a boundary.
      // Sections here and the card summary share this rule so the two
      // surfaces can never disagree on the same text.
      const nextRaw = all[idx + 1] || "";
      const next = nextRaw.endsWith("\r") ? nextRaw.slice(0, -1) : nextRaw;
      const headerlessBoundary =
        line.startsWith("--- ") &&
        next.startsWith("+++ ") &&
        !sawGitHeader &&
        cur !== null &&
        cur.lines.some((l) => l.startsWith("+++ "));
      if (line.startsWith("diff --git ") || headerlessBoundary) {
        if (cur) secs.push(cur);
        cur = blank();
        if (line.startsWith("diff --git ")) {
          cur.header = line;
          sawGitHeader = true;
        }
      }
      if (!cur) cur = blank();
      cur.lines.push(line);
      if (line.startsWith("+++ b/") && !cur.path)
        // slice, not split: paths may contain spaces (renames too)
        cur.path = line.slice("+++ b/".length);
      else if (line.startsWith("+++ ") && !cur.path)
        // Headerless `diff -u` (no b/ prefix): the +++ line names the file.
        cur.path = line.slice("+++ ".length);
      else if (line.startsWith("@@")) {
        cur.hunks++;
        cur.inHunk = true;
      } else if (cur.inHunk && line.startsWith("+")) cur.add++;
      else if (cur.inHunk && line.startsWith("-")) cur.del++;
    }
    if (cur) secs.push(cur);
    for (const s of secs) {
      if (!s.path && s.header) {
        const m = s.header.match(/^diff --git a\/(.*) b\/(.*)$/);
        s.path = m ? m[2] : s.header.slice("diff --git ".length);
      }
      if (!s.path) s.path = "(diff)";
    }
    return secs;
  }

  // The card's diff gate (#1164): the old app.js sniff's markers, moved
  // here with the panel — minus the bare `@@` substring arm. That arm used
  // to merely also open the panel next to a verbatim dump; as a card gate
  // it would collapse a Shell result like `grep "@@"` output behind a
  // mislabeled `Diff:` summary (round-1 review MINOR). A hunk header is
  // `@@ ... @@`-shaped instead, and the `+++ b/`/`--- a/` file markers
  // already cover every real unified diff. Counting is hunk-aware like
  // `diffFileSections` below: `+++`/`---` markers and `++`-prefixed content
  // never count as changes, and a `diff --git` header — or a headerless
  // `--- `/`+++ ` chunk boundary — resets the hunk.
  function looksLikeDiff(text) {
    if (typeof text !== "string") return false;
    // One anchored line scan (#1165 round-2): every arm must start a line —
    // a `diff --git` header, a `--- a/`/`+++ b/` file marker, or a real
    // hunk header `@@ -a,b +c,d @@`. Mid-line prose (`@@ deploy @@ done`,
    // a doc quoting `--- a/`) must never collapse a card behind a
    // mislabeled summary.
    for (const raw of text.split("\n")) {
      const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
      if (
        line.startsWith("diff --git ") ||
        line.startsWith("--- a/") ||
        line.startsWith("+++ b/") ||
        /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)
      )
        return true;
    }
    return false;
  }
  function diffSummary(text) {
    let add = 0;
    let del = 0;
    let files = 0;
    let headerless = 0;
    let inHunk = false;
    const all = text.split("\n");
    for (let idx = 0; idx < all.length; idx++) {
      const raw = all[idx];
      const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
      if (line.startsWith("diff --git ")) {
        files++;
        inHunk = false;
        continue;
      }
      // Headerless `diff -u` boundary — the same lookahead rule
      // `diffFileSections` uses above, so summary and panel agree.
      const nextRaw = all[idx + 1] || "";
      const next = nextRaw.endsWith("\r") ? nextRaw.slice(0, -1) : nextRaw;
      if (line.startsWith("--- ") && next.startsWith("+++ ") && files === 0) {
        headerless++;
        inHunk = false;
        continue;
      }
      if (line.startsWith("@@")) inHunk = true;
      else if (inHunk && line.startsWith("+")) add++;
      else if (inHunk && line.startsWith("-")) del++;
    }
    // No git headers: one file, plus one per headerless boundary above.
    const fileCount = files > 0 ? files : Math.max(headerless, 1);
    return {
      add,
      del,
      files: fileCount,
      label:
        "+" +
        add +
        " \u2212" +
        del +
        " \u00B7 " +
        fileCount +
        (fileCount === 1 ? " file" : " files"),
    };
  }
  function create(deps) {
    const { $ } = deps;
    let currentDiffText = "";

    function showDiffPreview(title, diffText) {
      const panel = $("diff-panel");
      const titleEl = $("diff-title");
      const bodyEl = $("diff-content");
      if (!panel || !titleEl || !bodyEl) return;
      currentDiffText = diffText || "";
      titleEl.textContent = title || "\u{1F4C4} Diff Preview";
      bodyEl.innerHTML = "";
      const doc = bodyEl.ownerDocument;
      const secs = diffFileSections(currentDiffText);
      // The first section WITH a file header starts open; a headerless
      // preamble must not steal that slot.
      const openIdx = secs.findIndex((s) => s.header);
      secs.forEach((sec, idx) => {
        const det = doc.createElement("details");
        det.className = "diff-file";
        if (idx === (openIdx >= 0 ? openIdx : 0)) det.setAttribute("open", "");
        const sum = doc.createElement("summary");
        sum.className = "diff-file-head";
        const meta = doc.createElement("span");
        meta.className = "diff-file-meta";
        meta.textContent =
          "+" +
          sec.add +
          " \u2212" +
          sec.del +
          (sec.hunks
            ? " \u00B7 " + sec.hunks + (sec.hunks === 1 ? " hunk" : " hunks")
            : "");
        const name = doc.createElement("span");
        name.className = "diff-file-name";
        name.textContent = sec.path;
        sum.appendChild(name);
        sum.appendChild(meta);
        det.appendChild(sum);
        for (const line of sec.lines) {
          const lineEl = doc.createElement("div");
          lineEl.className = "diff-line";
          if (line.startsWith("+") && !line.startsWith("+++"))
            lineEl.classList.add("diff-line-add");
          else if (line.startsWith("-") && !line.startsWith("---"))
            lineEl.classList.add("diff-line-del");
          else if (line.startsWith("@@"))
            lineEl.classList.add("diff-line-hunk");
          else if (/^(diff |index |---|\+\+\+)/.test(line))
            lineEl.classList.add("diff-line-meta");
          lineEl.textContent = line || " ";
          det.appendChild(lineEl);
        }
        bodyEl.appendChild(det);
      });
      panel.classList.remove("hidden");
    }

    $("btn-close-diff")?.addEventListener("click", () => {
      $("diff-panel")?.classList.add("hidden");
    });
    $("btn-copy-diff")?.addEventListener("click", () => {
      if (!currentDiffText) return;
      navigator.clipboard.writeText(currentDiffText).then(() => {
        const btn = $("btn-copy-diff");
        if (!btn) return;
        const old = btn.textContent;
        btn.textContent = "\u2713 Copied!";
        setTimeout(() => (btn.textContent = old), 1500);
      });
    });

    return { showDiffPreview, looksLikeDiff, diffSummary };
  }

  window.KervanDiffPanel = { create };
})();
