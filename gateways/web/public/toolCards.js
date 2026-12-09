/**
 * Tool call/result cards and diff preview panel (#726, #724).
 *
 * Tool cards render into the owning tab's transcript container whether or not
 * that tab is currently active, so backgrounded tabs never lose tool cards or
 * drop their results (#724).
 */
(function () {
  "use strict";

  function isShellToolName(name) {
    return ["shell", "bash", "sh", "pwsh"].includes(
      String(name || "")
        .trim()
        .toLowerCase(),
    );
  }

  function formatToolSummary(toolName, inp) {
    if (isShellToolName(toolName) && inp.command) return "$ " + inp.command;
    if (["FileRead", "Read"].includes(toolName) && inp.file_path)
      return "\u{1F4C4} " + inp.file_path;
    if (["FileWrite", "Write"].includes(toolName) && inp.file_path)
      return "\u270F\uFE0F " + inp.file_path;
    if (["FileEdit", "Edit"].includes(toolName) && inp.file_path)
      return "\u270E " + inp.file_path;
    if (toolName === "GrepTool" && inp.pattern)
      return "\u{1F50D} /" + inp.pattern + "/";
    if (toolName === "GlobTool" && inp.pattern)
      return "\u{1F4C2} " + inp.pattern;
    if (toolName === "WebSearchTool" && inp.query)
      return '\u{1F50E} "' + inp.query + '"';
    if (toolName === "WebFetchTool" && inp.url) return "\u{1F310} " + inp.url;
    if (toolName === "AgentTool" && inp.prompt)
      return "\u{1F916} " + inp.prompt;
    return toolName;
  }

  function renderWebSearchResults(el, output, esc) {
    const results = output.results || [];
    if (!results.length) return false;
    // Result URLs are third-party content: esc() neutralizes HTML but not
    // URL schemes, so the href is restricted to http(s) like the smart UI's
    // escHref guard — "javascript:" collapses to "#".
    const safeHref = (u) => (/^https?:\/\//i.test(String(u)) ? String(u) : "#");
    el.className = "tool-body tool-result-ok";
    el.innerHTML = results
      .slice(0, 8)
      .map(
        (x) =>
          '<div style="margin-bottom:6px"><a href="' +
          // esc() must still wrap safeHref(): the scheme allowlist picks the
          // value but does not HTML-escape it, and quotes inside an http(s)
          // URL would otherwise break out of the href attribute.
          esc(safeHref(x.url)) +
          '" target="_blank" rel="noopener noreferrer" style="color:var(--blue)">' +
          esc(x.title) +
          '</a><br><span style="font-size:11px;color:var(--text-dim)">' +
          esc((x.snippet || "").slice(0, 120)) +
          "</span></div>",
      )
      .join("");
    return true;
  }

  function renderToolImages(el, output, showImageModal) {
    if (!output || typeof output !== "object") return false;
    const doc = el.ownerDocument;
    if (output.type === "image" && output.source && output.source.data) {
      el.className = "tool-body";
      el.innerHTML = "";
      const ie = doc.createElement("img");
      ie.src =
        "data:" +
        (output.source.media_type || "image/png") +
        ";base64," +
        output.source.data;
      ie.className = "tool-image";
      ie.onclick = () => showImageModal(ie.src);
      el.appendChild(ie);
      if (output.prompt) {
        const cap = doc.createElement("div");
        cap.style.cssText =
          "font-size:11px;color:var(--text-dim);margin-top:4px";
        cap.textContent = output.prompt;
        el.appendChild(cap);
      }
      return true;
    }
    if (Array.isArray(output.content)) {
      const imgs = output.content.filter(
        (c) => c?.type === "image" && (c?.data || c?.source?.data),
      );
      if (imgs.length) {
        el.className = "tool-body";
        el.innerHTML = "";
        for (const i of imgs) {
          const ie = doc.createElement("img");
          ie.src =
            i.source && i.source.data
              ? "data:" +
                (i.source.media_type || "image/png") +
                ";base64," +
                i.source.data
              : "data:" + (i.mimeType || "image/png") + ";base64," + i.data;
          ie.className = "tool-image";
          ie.onclick = () => showImageModal(ie.src);
          el.appendChild(ie);
        }
        return true;
      }
    }
    if (output.type === "image" && output.data) {
      el.className = "tool-body";
      el.innerHTML = "";
      const ie = doc.createElement("img");
      ie.src =
        "data:" + (output.mimeType || "image/png") + ";base64," + output.data;
      ie.className = "tool-image";
      ie.onclick = () => showImageModal(ie.src);
      el.appendChild(ie);
      return true;
    }
    return false;
  }

  function formatToolOutputText(name, output) {
    if (typeof output === "string") return output;
    if (!output || typeof output !== "object") return "";
    if (isShellToolName(name)) return output.output || output.stdout || "";
    if (["FileRead", "Read"].includes(name))
      return (
        (output.lines_read || output.total_lines || "?") +
        " lines from " +
        (output.file_path || "")
      );
    if (["FileWrite", "Write"].includes(name))
      return (
        (output.file_path || "") +
        " (" +
        (output.bytes_written || "?") +
        " bytes)"
      );
    if (name === "GrepTool") return (output.matches || []).length + " matches";
    if (name === "GlobTool") return (output.files || []).length + " files";
    if (name === "AgentTool") return output.result || "done";
    return (
      output.output ||
      output.stdout ||
      output.content ||
      output.result ||
      JSON.stringify(output).slice(0, 500)
    );
  }

  function create(deps) {
    const {
      getActiveTab,
      ensureAssistantMessageFor,
      beginStick,
      endStick,
      esc,
      showImageModal,
      $,
    } = deps;
    let currentDiffText = "";

    function addToolCall(toolName, input, toolUseId, tab) {
      const target = tab || getActiveTab();
      if (!target || !target.state) return;
      const isActive = target === getActiveTab();
      const stick = isActive ? beginStick() : null;
      if (target.state._currentTextEl) target.state._currentTextEl = null;
      const body = ensureAssistantMessageFor(target);
      const d = body.ownerDocument.createElement("details");
      d.className = "tool-call";
      const inp = typeof input === "object" && input ? input : {};
      const summary = formatToolSummary(toolName, inp);
      d.innerHTML =
        "<summary>\u26A1 " +
        esc(summary) +
        '</summary><div class="tool-body" id="tool-' +
        esc(toolUseId) +
        '">Running\u2026</div>';
      body.appendChild(d);
      target.state.pendingTools.set(toolUseId, {
        name: toolName,
        input: inp,
        el: d,
      });
      if (stick) endStick(stick);
    }

    function addToolResult(toolUseId, output, isError, tab) {
      const target = tab || getActiveTab();
      if (!target || !target.state) return;
      const isActive = target === getActiveTab();
      const tool = target.state.pendingTools.get(toolUseId);
      const stick = isActive ? beginStick() : null;
      target.state.pendingTools.delete(toolUseId);
      const el = tool?.el?.querySelector(".tool-body");
      if (!el) return;
      const name = tool?.name || "";
      if (
        ["WebSearchTool", "Search"].includes(name) &&
        !isError &&
        output &&
        typeof output === "object" &&
        renderWebSearchResults(el, output, esc)
      ) {
        if (stick) endStick(stick);
        return;
      }
      if (renderToolImages(el, output, showImageModal)) {
        if (stick) endStick(stick);
        return;
      }
      el.className =
        "tool-body " + (isError ? "tool-result-err" : "tool-result-ok");
      el.textContent =
        (isError ? "\u2717 " : "\u2713 ") + formatToolOutputText(name, output);
      if (stick) endStick(stick);
    }

    function showDiffPreview(title, diffText) {
      const panel = $("diff-panel");
      const titleEl = $("diff-title");
      const bodyEl = $("diff-content");
      if (!panel || !titleEl || !bodyEl) return;
      currentDiffText = diffText || "";
      titleEl.textContent = title || "\u{1F4C4} Diff Preview";
      bodyEl.innerHTML = "";
      currentDiffText.split("\n").forEach((line) => {
        const lineEl = bodyEl.ownerDocument.createElement("div");
        lineEl.className = "diff-line";
        if (line.startsWith("+") && !line.startsWith("+++"))
          lineEl.classList.add("diff-line-add");
        else if (line.startsWith("-") && !line.startsWith("---"))
          lineEl.classList.add("diff-line-del");
        else if (line.startsWith("@@")) lineEl.classList.add("diff-line-hunk");
        else if (/^(diff |index |---|\+\+\+)/.test(line))
          lineEl.classList.add("diff-line-meta");
        lineEl.textContent = line || " ";
        bodyEl.appendChild(lineEl);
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

    return { addToolCall, addToolResult, showDiffPreview };
  }

  window.KervanToolCards = { create };
})();
