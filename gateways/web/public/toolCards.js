/**
 * Tool call/result cards (#726, #724). The diff preview panel lives in
 * diffPanel.js since #1160, and since #1164 it opens only on demand: a diff
 * result collapses the card's raw dump to a one-line
 * `+N −M · K files · K hunks` summary plus a `View diff` button, so the same
 * diff never sits verbatim in the transcript AND auto-opened in a side panel.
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

  // Plain text carried by a tool result, shared by the transcript card and
  // its #1164 diff gate. A Shell result is an object ({stdout, stderr,
  // exit_code, output} — bash_tool.rs); stringifying it collapsed every
  // diff newline into a literal \n (#1160). Only string fields count —
  // array content blocks (MCP images) yield "", never a value the gate's
  // `.includes` sniff would crash on.
  function toolOutputText(name, output) {
    if (typeof output === "string") return output;
    if (!output || typeof output !== "object") return "";
    const text = (v) => (typeof v === "string" && v ? v : "");
    if (isShellToolName(name))
      return text(output.output) || text(output.stdout);
    return (
      text(output.output) ||
      text(output.stdout) ||
      text(output.content) ||
      text(output.result)
    );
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
      showDiffPreview,
      looksLikeDiff = () => false,
      diffSummary = () => ({
        add: 0,
        del: 0,
        files: 1,
        hunks: 0,
        label: "+0 \u22120 \u00B7 1 file \u00B7 0 hunks",
      }),
      $,
    } = deps;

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

    // #1164: a diff result, one line deep. The raw text is held in the
    // closure only, so it reaches the DOM solely through the panel the
    // button opens. `showDiffPreview` is an optional dep by design — a
    // missing or dead diff panel must never turn a click into a throw.
    function renderDiffSummary(el, text, name) {
      const doc = el.ownerDocument;
      const summary = diffSummary(text);
      el.textContent = "";
      const line = doc.createElement("span");
      const mark = doc.createElement("span");
      mark.className = "tool-result-ok";
      mark.textContent = "\u2713 ";
      line.appendChild(mark);
      line.appendChild(doc.createTextNode("Diff: " + summary.label));
      el.appendChild(line);
      el.appendChild(doc.createElement("br"));
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "tool-diff-btn";
      btn.textContent = "View diff";
      btn.setAttribute("aria-label", "View diff: " + summary.label);
      btn.addEventListener("click", () => {
        if (typeof showDiffPreview === "function")
          showDiffPreview("\u{1F4C4} Tool Diff: " + (name || "Git"), text);
      });
      el.appendChild(btn);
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
      // #1164: a successful diff result renders as a one-line summary with a
      // `View diff` button; the raw text lives only behind that click, in
      // the side panel. Everything else keeps its verbatim dump.
      const text = toolOutputText(name, output);
      if (!isError && looksLikeDiff(text)) {
        renderDiffSummary(el, text, name);
        if (stick) endStick(stick);
        return;
      }
      el.textContent =
        (isError ? "\u2717 " : "\u2713 ") + formatToolOutputText(name, output);
      if (stick) endStick(stick);
    }

    return { addToolCall, addToolResult, toolOutputText };
  }

  window.KervanToolCards = { create };
})();
