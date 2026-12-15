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

  // Per-file sections of a unified diff: +/− counted only inside hunks, and
  // each hunk's remaining old/new line counts come from its
  // `@@ -a,b +c,d @@` header. That keeps `+++` markers and `++`-prefixed
  // content from being miscounted, and makes a deleted `--- ` line followed
  // by an added `+++ ` line inside an active hunk stay content instead of
  // opening a phantom file. Lines before the first header (a `git log -p`
  // preamble) form a headerless section.
  function diffFileSections(diffText) {
    const secs = [];
    let cur = null;
    const blank = () => ({
      header: "",
      path: "",
      lines: [],
      kinds: [],
      add: 0,
      del: 0,
      hunks: 0,
      oldLeft: 0,
      newLeft: 0,
      isFile: false,
    });
    const all = diffText.split("\n");
    let sawGitHeader = false;
    for (let idx = 0; idx < all.length; idx++) {
      const raw = all[idx];
      const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
      const nextRaw = all[idx + 1] || "";
      const next = nextRaw.endsWith("\r") ? nextRaw.slice(0, -1) : nextRaw;
      const active = cur !== null && (cur.oldLeft > 0 || cur.newLeft > 0);
      // A headerless `diff -u` boundary: a `--- ` line followed by `+++ `
      // starts a new file section, except inside an active hunk where the
      // pair is deleted/added content. Once a `diff --git` header is seen,
      // git diffs split on those headers only.
      const boundary =
        !sawGitHeader &&
        line.startsWith("--- ") &&
        next.startsWith("+++ ") &&
        !active &&
        cur !== null &&
        cur.lines.length > 0;
      if (line.startsWith("diff --git ") || boundary) {
        if (cur) secs.push(cur);
        cur = blank();
        if (line.startsWith("diff --git ")) {
          cur.header = line;
          cur.isFile = true;
          sawGitHeader = true;
        }
      }
      if (!cur) cur = blank();
      const hunk = line.match(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/);
      let kind = "meta";
      if (hunk) {
        cur.hunks++;
        cur.isFile = true;
        cur.oldLeft = hunk[2] === undefined ? 1 : Number(hunk[2]);
        cur.newLeft = hunk[4] === undefined ? 1 : Number(hunk[4]);
        kind = "hunk";
      } else if (active && line.startsWith("+")) {
        cur.add++;
        if (cur.newLeft > 0) cur.newLeft--;
        kind = "add";
      } else if (active && line.startsWith("-")) {
        cur.del++;
        if (cur.oldLeft > 0) cur.oldLeft--;
        kind = "del";
      } else if (active && line.startsWith(" ")) {
        if (cur.oldLeft > 0) cur.oldLeft--;
        if (cur.newLeft > 0) cur.newLeft--;
        kind = "context";
      } else if (!active && line.startsWith("+++ ")) {
        // Headerless `diff -u` (no b/ prefix) also names the file; slice, not
        // split, so paths with spaces (renames too) survive.
        if (!cur.path) {
          cur.path = line.startsWith("+++ b/")
            ? line.slice("+++ b/".length)
            : line.slice("+++ ".length);
        }
        cur.isFile = true;
      } else if (!/^(diff |index |--- |\+\+\+ |@@)/.test(line)) {
        kind = "context";
      }
      cur.lines.push(line);
      cur.kinds.push(kind);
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

  // The card's diff gate (#1164): moved here with the panel. Markers must
  // start a line — a `diff --git` header, a `--- a/`/`+++ b/` file marker,
  // or a hunk header `@@ -a,b +c,d @@` — so mid-line prose (`@@ deploy @@
  // done`, a doc quoting `--- a/`) and a bare `@@` substring in tool output
  // never collapse a card behind a mislabeled summary.
  function looksLikeDiff(text) {
    if (typeof text !== "string") return false;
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

  // One line of card summary, aggregated from the same sections the panel
  // renders so counts and hunks can never disagree with what opens.
  function diffSummary(text) {
    let add = 0;
    let del = 0;
    let hunks = 0;
    let files = 0;
    for (const sec of diffFileSections(text)) {
      if (!sec.isFile) continue;
      add += sec.add;
      del += sec.del;
      hunks += sec.hunks;
      files++;
    }
    if (files === 0) files = 1;
    return {
      add,
      del,
      files,
      hunks,
      label:
        "+" +
        add +
        " \u2212" +
        del +
        " \u00B7 " +
        files +
        (files === 1 ? " file" : " files") +
        " \u00B7 " +
        hunks +
        (hunks === 1 ? " hunk" : " hunks"),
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
        sec.lines.forEach((line, i) => {
          const lineEl = doc.createElement("div");
          lineEl.className = "diff-line";
          const kind = sec.kinds[i];
          if (kind === "add") lineEl.classList.add("diff-line-add");
          else if (kind === "del") lineEl.classList.add("diff-line-del");
          else if (kind === "hunk") lineEl.classList.add("diff-line-hunk");
          else if (kind === "meta") lineEl.classList.add("diff-line-meta");
          lineEl.textContent = line || " ";
          det.appendChild(lineEl);
        });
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
