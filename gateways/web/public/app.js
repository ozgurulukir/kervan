/** Kervan Web Frontend — with tab support */
const $ = (id) => document.getElementById(id);

// ── Narrow-screen sidebar drawer (#719) ──
// Below the layout breakpoint the sidebar is off-canvas (style.css); the toggle
// is hidden above it, so this is inert on a desktop. `aria-expanded` is the only
// thing that tells a screen reader the drawer state, so it is set here and
// nowhere else — a11y.js closes the drawer by clicking the same toggle.
function setSidebarOpen(open) {
  const sidebar = $("sidebar");
  if (!sidebar) return;
  const wasOpen = sidebar.classList.contains("drawer-open");
  sidebar.classList.toggle("drawer-open", open);
  $("btn-sidebar")?.setAttribute("aria-expanded", String(open));
  $("sidebar-backdrop")?.classList.toggle("hidden", !open);
  if (open === wasOpen) return;
  // The drawer precedes #chat-area in the DOM, so focus left on the toggle would
  // never reach its contents with Tab. Move focus in on open, and back out on
  // close so the operator is not stranded on an off-canvas element.
  if (open) $("sidebar").querySelector("button, input, select")?.focus();
  else if (sidebar.contains(document.activeElement)) $("btn-sidebar")?.focus();
}
$("btn-sidebar")?.addEventListener("click", () => {
  setSidebarOpen(!$("sidebar")?.classList.contains("drawer-open"));
});
$("sidebar-backdrop")?.addEventListener("click", () => setSidebarOpen(false));
// One place closes the drawer for every control inside it: any button that opens
// a panel (or a tab) would otherwise leave the drawer over its own result, and a
// modal at z 100 with a drawer at z 60 behind it confuses Escape and the Tab trap.
$("sidebar")?.addEventListener("click", (event) => {
  if (event.target.closest("button")) setSidebarOpen(false);
});
const messagesEl = $("messages"),
  inputEl = $("input"),
  btnSend = $("btn-send"),
  btnAbort = $("btn-abort"),
  btnCompact = $("btn-compact");
const sessionInfoEl = $("session-info"),
  statusTextEl = $("status-text"),
  projectListEl = $("project-list");
const searchInput = $("search-input"),
  searchOverlay = $("search-overlay"),
  searchResults = $("search-results");
const tabBarEl = $("tab-bar");
const uploadBtn = $("uploadBtn"),
  imageInput = $("imageInput"),
  imagePreviewEl = $("imagePreview");
const docUploadBtn = $("docUploadBtn"),
  docInput = $("docInput"),
  docPreviewEl = $("docPreview");

// Pending image attachments: [{ file, dataUrl, mediaType }]
let pendingImages = [];

// Pending document attachments: [{ file, mediaType, base64 }]
let pendingDocuments = [];

marked.setOptions({ breaks: true });

// marked v5+ dropped the `highlight` option — the old setOptions callback
// was dead code and nothing on the page was ever highlighted. Wire hljs
// through the renderer API instead. renderMermaidBlocks / SmartUI key on
// the `language-<lang>` class and code.textContent, which this preserves.
// S1: the live stream tail re-parses every frame, so while
// streamTailPlainRender is set code blocks render escaped-but-plain and
// only pick up highlighting at settle/turn-boundary full renders.
let streamTailPlainRender = false;
function highlightCode(code, lang) {
  if (streamTailPlainRender) return esc(code);
  if (typeof hljs === "undefined") return esc(code); // CDN failed → degrade
  if (lang && hljs.getLanguage(lang))
    return hljs.highlight(code, { language: lang }).value;
  return hljs.highlightAuto(code).value;
}
function renderCodeBlock(token) {
  // Fence info strings are model-controlled; keep only class-safe chars.
  const lang = (token.lang || "").trim().split(/\s+/)[0];
  const safe = lang.replace(/[^a-zA-Z0-9_+#.-]/g, "");
  const cls = "hljs" + (safe ? " language-" + safe : "");
  return (
    '<pre><code class="' +
    cls +
    '">' +
    highlightCode(token.text, safe) +
    "</code></pre>\n"
  );
}
marked.use({ renderer: { code: renderCodeBlock } });

// Mermaid (3.3 MB) and html2pdf (0.9 MB) load on first use (vendor-loader.js,
// which also re-runs the theme's initialize(); securityLevel "strict", #468).
const KV = window.KervanVendor;

// ── Diagram SVG sanitizer (#468) ──
// Model- or agent-produced diagram source reaches the DOM as rendered SVG.
// Strict mermaid neutralizes HTML labels itself; this wrapper is the second
// layer before every innerHTML sink: run DOMPurify's SVG profile when the
// markdown sanitizer is present, then unconditionally strip script blocks,
// event-handler attributes and dangerous URL schemes from the string, so a
// sanitizer outage cannot turn a diagram into markup in the gateway origin.
function sanitizeDiagramSvg(svg) {
  let out = String(svg ?? "");
  if (typeof DOMPurify !== "undefined" && DOMPurify.sanitize) {
    out = DOMPurify.sanitize(out, {
      USE_PROFILES: { svg: true, svgFilters: true },
      ADD_ATTR: ["xmlns", "xmlns:xlink"],
    });
  }
  // Script elements never survive; drop the element and any stray open tag.
  out = out.replace(/<script[\s\S]*?<\/script\s*>/gi, "");
  out = out.replace(/<script[^>]*\/?>/gi, "");
  // Event-handler attributes: drop the whole attribute.
  out = out.replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "");
  // Dangerous URL schemes on link attributes: drop the whole attribute
  // (data: images stay — CSP img-src allows them; only script-bearing
  // schemes are removed).
  out = out.replace(
    /\s(href|xlink:href)\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi,
    (attr) =>
      /(?:javascript|vbscript|data:text\/html)\s*:/i.test(attr) ? "" : attr,
  );
  return out;
}

// ── Mermaid diagrams ──
async function renderMermaidBlocks(container) {
  const blocks = container.querySelectorAll("pre code.language-mermaid");
  if (!blocks.length) return;
  // No diagrams, no 3.3 MB download; a blocked bundle leaves the source text.
  try {
    await KV.load("mermaid");
  } catch {
    return;
  }
  for (const code of blocks) {
    const pre = code.parentElement;
    const text = code.textContent || "";
    try {
      const { svg } = await mermaid.render(
        "mermaid-" + Math.random().toString(36).slice(2),
        text,
      );
      const wrapper = document.createElement("div");
      wrapper.className = "mermaid-block";
      wrapper.innerHTML = sanitizeDiagramSvg(svg);
      pre.replaceWith(wrapper);
    } catch (e) {
      pre.classList.add("mermaid-error");
      code.textContent =
        "// Mermaid render error: " + (e.message || "") + "\n" + text;
    }
  }
}

// ── Stick-to-bottom scrolling + jump-to-latest pill (shortlist item 1) ──
// Docs: docs/history/web-ui-polish-shortlist-2026-10-12.md
const SU = window.StreamUX || null;
const RC = window.KervanReconnect || null;
if (!RC) console.error("[kervan] reconnect.js not loaded — retry policy off");
// `?? 96` as well as the module check: a half-updated deploy (new app.js, older
// stream-ux.js) has `SU` without the field, and `undefined` here would let the
// module fall back to its own default — two "near the bottom" numbers on one page.
const STREAM_STICK_THRESHOLD_PX = SU?.STREAM_STICK_THRESHOLD_PX ?? 96;

function isNearBottomEl(el) {
  if (!el) return true;
  if (SU) return SU.isNearBottom(el, STREAM_STICK_THRESHOLD_PX);
  return (
    el.scrollHeight - el.scrollTop - el.clientHeight <=
    STREAM_STICK_THRESHOLD_PX
  );
}

// Proximity is computed BEFORE a mutation (append) and the actual
// scroll happens AFTER it — see endStick(). Calling scrollToBottom()
// after an append would always measure the post-append gap and never
// stick, so mutating helpers capture the intent at entry instead.
function beginStick() {
  return isNearBottomEl(getActiveMsgEl());
}
// Reduced motion: JS smooth scrolls must honor prefers-reduced-motion too
// (the CSS media block only covers scroll-behavior, not scrollTo behavior).
function prefersReducedMotion() {
  return !!(
    window.matchMedia &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

// I2: `.tab-messages` sets scroll-behavior:smooth, so a bare scrollTop
// assignment ANIMATES — the next frame's stick check would measure the
// mid-animation position and auto-follow disengages during fast streams
// (pill pops up though the reader never scrolled). Stick scrolling must
// be instant; only user-initiated jumps (jumpToLatest) stay smooth.
function stickScroll(el) {
  if (el.scrollTo) el.scrollTo({ top: el.scrollHeight, behavior: "instant" });
  else el.scrollTop = el.scrollHeight;
}
function endStick(stick) {
  const el = getActiveMsgEl();
  if (stick) {
    hideJumpPill();
    stickScroll(el);
  } else {
    showJumpPill();
  }
}

// Unconditional jump (user action / history load / pill click).
function scrollToBottom() {
  hideJumpPill();
  getActiveMsgEl().scrollTop = getActiveMsgEl().scrollHeight;
  suppressPillUntilScrollSettles();
}

// ── Jump-to-latest pill ──
const jumpPillEl = $("jump-latest");
function positionJumpPill() {
  if (!jumpPillEl) return;
  const el = getActiveMsgEl();
  const parent = jumpPillEl.offsetParent;
  if (!parent) return;
  const r = el.getBoundingClientRect();
  const pr = parent.getBoundingClientRect();
  jumpPillEl.style.left = r.left - pr.left + r.width / 2 + "px";
}
function showJumpPill() {
  if (!jumpPillEl) return;
  // P2-5: un-hide BEFORE positioning. offsetParent is null while the
  // .hidden class (display:none !important) is set, so positioning
  // first would silently bail and the pill's first appearance would
  // use the CSS left:50% fallback at the wrong spot.
  jumpPillEl.classList.remove("hidden");
  positionJumpPill();
}
function hideJumpPill() {
  if (jumpPillEl) jumpPillEl.classList.add("hidden");
}
function updateJumpPill() {
  if (!jumpPillEl) return;
  const el = getActiveMsgEl();
  if (!el || isNearBottomEl(el)) {
    hideJumpPill();
  } else {
    showJumpPill();
  }
}
function jumpToLatest() {
  const el = getActiveMsgEl();
  hideJumpPill();
  if (el.scrollTo)
    el.scrollTo({
      top: el.scrollHeight,
      behavior: prefersReducedMotion() ? "auto" : "smooth",
    });
  else el.scrollTop = el.scrollHeight;
  suppressPillUntilScrollSettles();
}

// I2: a programmatic smooth scroll (pill click, scrollToBottom) fires
// scroll events while the gap is still wide; gate pill updates until the
// motion settles so the just-hidden pill doesn't flicker back in
// mid-animation. Manual scrolling during the window is picked up ~150ms
// after it stops.
let pillSettleTimer = null;
function suppressPillUntilScrollSettles() {
  if (pillSettleTimer) clearTimeout(pillSettleTimer);
  pillSettleTimer = setTimeout(() => {
    pillSettleTimer = null;
    updateJumpPill();
  }, 150);
}

// Scroll events → pill visibility, throttled to one update per frame.
let pillScrollRaf = false;
function onMsgScroll() {
  if (pillSettleTimer) return;
  if (pillScrollRaf) return;
  pillScrollRaf = true;
  requestAnimationFrame(() => {
    pillScrollRaf = false;
    updateJumpPill();
  });
}
if (jumpPillEl) jumpPillEl.addEventListener("click", jumpToLatest);
messagesEl.addEventListener("scroll", onMsgScroll);
// Keep the pill centered if the window resizes while it is visible.
window.addEventListener("resize", () => {
  if (jumpPillEl && !jumpPillEl.classList.contains("hidden"))
    positionJumpPill();
});
function setStatus(t, c) {
  statusTextEl.textContent = t;
  statusTextEl.className = c || "";
}
function fmtTok(n) {
  return n >= 1000 ? (n / 1000).toFixed(1) + "k" : String(n);
}
function esc(s) {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}
// Regex-escape before building a highlighter RegExp: esc() only HTML-escapes,
// so metacharacters like "(" make the RegExp throw (killing the whole search
// overlay) or match wrongly.
function escapeRegExp(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
// Model-controlled markdown must never reach innerHTML unsanitized: marked
// passes raw HTML through and transcripts are downstream of fetched web
// content (prompt injection). Degrade to escaped plain text if the
// sanitizer CDN failed — never render marked output raw.
function renderMarkdown(text) {
  if (typeof DOMPurify === "undefined") {
    return (
      '<div class="md-plain">' + esc(text).replace(/\n/g, "<br>") + "</div>"
    );
  }
  return DOMPurify.sanitize(marked.parse(text));
}
function showImageModal(src) {
  const m = document.createElement("div");
  m.className = "image-modal";
  const img = document.createElement("img");
  img.src = src;
  m.appendChild(img);
  m.onclick = () => m.remove();
  document.body.appendChild(m);
}
// Tab state management
const tabs = new Map(); // cwd -> {ws, msgEl, state, label}
let activeTab = null; // cwd of active tab
/**
 * Chips drawn after the session tabs on every render (the graph toggle is one).
 * A list, not a monkey-patched `renderTabBar`: the old code re-assigned that
 * function from two places — once per `activateTab` and once at module level —
 * so each activation stacked another wrapper around the last one (#721).
 *
 * That wrapper existed only to write `localStorage["kervan-tabs"]`, which no code
 * has ever read back (the open tab list was never restored on reload). The write
 * went with it; restoring tabs is #723.
 */
const tabBarExtras = [];

/**
 * Append a message row to the active transcript and keep it bounded. Every
 * `.msg` row goes through here, so a new renderer cannot bypass the window.
 */
function appendMessageRow(el) {
  getActiveMsgEl().appendChild(el);
  capTranscriptFor(tabs.get(activeTab));
}

/**
 * Keep a tab's transcript inside its bounded window (#721). Rows that are still
 * being written (`currentAssistantEl`) or that own a pending tool call are never
 * dropped, and nothing is trimmed mid-stream.
 */
function capTranscriptFor(tab) {
  if (!tab) return 0;
  const pending = [...tab.state.pendingTools.values()];
  // Optional call: `tabStore.js` is a separate file, so a half-updated deploy
  // (new app.js, no module) degrades to "unbounded transcript" rather than to
  // "nothing renders". Absence, not failure: a throw still propagates.
  return (
    window.KervanTabs?.capTranscript({
      container: tab.msgEl,
      // The rows a turn is still writing: the streaming assistant row (which also
      // owns `_thinkingEl` and `_currentTextEl`) and any row holding a tool call
      // that has not returned. Those two cover everything a turn writes, which is
      // why no separate "is streaming, do not trim" guard exists — and with one, a
      // long turn overran the window until it finished, the only time it matters.
      // An abandoned call keeps no protection: every path that ends or restarts a
      // turn clears the map, because a stale entry would pin its row for the life
      // of the tab and the eviction budget would walk past the streaming row.
      keep: (row) =>
        row === tab.state.currentAssistantEl ||
        pending.some((tool) => tool && tool.el && row.contains(tool.el)),
      nearBottomPx: STREAM_STICK_THRESHOLD_PX,
      onOpenHistory: () => $("btn-history")?.click(),
    }) ?? 0
  );
}

function createTab(cwd, label) {
  const msgEl = document.createElement("div");
  msgEl.className = "tab-messages";
  // The live region belongs on the container replies land in, not on #messages.
  window.KervanA11y?.decorateTranscript(msgEl);
  msgEl.addEventListener("scroll", onMsgScroll);
  msgEl.style.display = "none";
  messagesEl.parentNode.insertBefore(msgEl, messagesEl);
  const state = {
    currentText: "",
    isStreaming: false,
    toolCount: 0,
    queryStartTime: 0,
    currentAssistantEl: null,
    pendingTools: new Map(),
    sessionId: "",
    msgCount: 0,
    contextTokens: 0,
    totalCost: 0,
    loopNum: 0,
    loopToolCount: 0,
    lastStreamType: "",
    thinkingText: "",
    _thinkingEl: null,
  };
  const tab = { ws: null, msgEl, state, label, cwd };
  tabs.set(cwd, tab);
  renderTabBar();
  return tab;
}

function updateSessionInfo(tab, cwd) {
  const isHome =
    cwd === "__home__" ||
    cwd === "__default__" ||
    tab.state.sessionId === "home";
  sessionInfoEl.innerHTML =
    "Session: <span>" +
    esc(tab.state.sessionId || "?") +
    "</span><br>CWD: <span>" +
    esc(isHome ? "🏠 Home Base (~)" : cwd) +
    "</span><br>Messages: <span>" +
    (tab.state.msgCount || 0) +
    "</span><br>Context: <span>" +
    fmtTok(tab.state.contextTokens) +
    "</span>" +
    (tab.state.totalCost > 0
      ? ' · <span style="color:var(--yellow)">$' +
        tab.state.totalCost.toFixed(4) +
        "</span>"
      : "");
}
function activateTab(cwd) {
  const tab = tabs.get(cwd);
  if (!tab) return;
  // Hide all tab message containers, show the active one
  tabs.forEach((t) => {
    t.msgEl.style.display = "none";
  });
  tab.msgEl.style.display = "block";
  activeTab = cwd;
  const isHome =
    cwd === "__home__" ||
    cwd === "__default__" ||
    tab.state.sessionId === "home";
  // Update session info
  updateSessionInfo(tab, cwd);
  document.title =
    "Kervan - " + (isHome ? "Home HQ" : cwd.split("/").pop() || cwd);
  setStatus(
    tab.ws?.readyState === 1 ? "Connected" : "Connecting…",
    tab.ws?.readyState === 1 ? "connected" : "",
  );
  RC?.reviveIfDead(tab, cwd, connectTab);
  renderTabBar();
  // Update project list active state
  projectListEl.querySelectorAll(".project-item").forEach((el) => {
    if (el.dataset.cwd === "__home__") {
      el.classList.toggle("active", isHome);
    } else {
      el.classList.toggle("active", !isHome && el.dataset.cwd === cwd);
    }
  });
  // Restore busy state for this tab
  setBusy(tab.state.queryStartTime > 0);
  // A refusal parked while this tab was in the background is written here: the row
  // belongs to the tab, not to whatever was on screen when the frame arrived.
  if (tab.state.submitNotice) {
    addSystemMessage("\u26A0 " + esc(tab.state.submitNotice));
    tab.state.submitNotice = null;
  }
  // A tab chosen from the narrow-screen drawer must dismiss it, or the drawer
  // covers the transcript it just opened.
  setSidebarOpen(false);
  updateJumpPill();
  capTranscriptFor(tab);
  inputEl.focus();
}

function closeTab(cwd) {
  if (tabs.size <= 1) return; // keep at least one tab
  const tab = tabs.get(cwd);
  if (!tab) return;
  if (tab.ws)
    try {
      tab.ws.close();
    } catch {}
  tab.msgEl.remove();
  tabs.delete(cwd);
  if (activeTab === cwd) {
    const remaining = [...tabs.keys()];
    if (remaining.length) activateTab(remaining[remaining.length - 1]);
  }
  renderTabBar();
}

function renderTabBar() {
  tabBarEl.innerHTML = "";
  tabs.forEach((tab, cwd) => {
    const el = document.createElement("div");
    el.className = "tab" + (cwd === activeTab ? " active" : "");
    const name = tab.label || cwd.split("/").pop() || cwd;
    el.innerHTML =
      esc(name) + '<span class="tab-close" title="Close">\u2715</span>';
    el.onclick = (e) => {
      if (e.target.classList.contains("tab-close")) {
        closeTab(cwd);
        return;
      }
      activateTab(cwd);
    };
    tabBarEl.appendChild(el);
  });
  for (const extra of tabBarExtras) extra(tabBarEl);
}

// Get the active tab's message container
function getActiveMsgEl() {
  return tabs.get(activeTab)?.msgEl || messagesEl;
}
function getActiveState() {
  return tabs.get(activeTab)?.state || {};
}
function getActiveWs() {
  return tabs.get(activeTab)?.ws || null;
}
// Message rendering (uses active tab's container)
function addUserMessage(text, imageDataUrls, docNames) {
  const el = document.createElement("div");
  el.className = "msg user";
  if (text) el.textContent = text;
  if (imageDataUrls && imageDataUrls.length) {
    const imgWrap = document.createElement("div");
    imgWrap.className = "user-images";
    for (const url of imageDataUrls) {
      const img = document.createElement("img");
      img.className = "user-msg-image";
      img.src = url;
      img.onclick = () => showImageModal(img.src);
      imgWrap.appendChild(img);
    }
    el.appendChild(imgWrap);
  }
  if (docNames && docNames.length) {
    const docWrap = document.createElement("div");
    docWrap.className = "user-docs";
    for (const name of docNames) {
      const tag = document.createElement("span");
      tag.className = "user-doc-tag";
      tag.textContent = "📄 " + name;
      docWrap.appendChild(tag);
    }
    el.appendChild(docWrap);
  }
  appendMessageRow(el);
  scrollToBottom();
}
function ensureAssistantMessage() {
  const s = getActiveState();
  if (!s.currentAssistantEl) {
    const el = document.createElement("div");
    el.className = "msg assistant";
    el.innerHTML =
      '<div class="msg-header">Kervan</div><div class="msg-content"></div>';
    // Reference first, append second: the trim inside `appendMessageRow` reads
    // `currentAssistantEl` to decide what it may not remove.
    s.currentAssistantEl = el;
    s._currentTextEl = null; // current text segment being streamed into
    appendMessageRow(el);
  }
  return s.currentAssistantEl.querySelector(".msg-content");
}
function ensureTextSegment() {
  const s = getActiveState();
  const container = ensureAssistantMessage();
  if (!s._currentTextEl) {
    s._currentTextEl = document.createElement("div");
    s._currentTextEl.className = "msg-body";
    container.appendChild(s._currentTextEl);
  }
  return s._currentTextEl;
}

function attachCodeCopyButtons(scope) {
  scope.querySelectorAll("pre").forEach((pre) => {
    if (pre.querySelector(".copy-btn")) return;
    pre.style.position = "relative";
    const c = pre.querySelector("code"),
      lm = c?.className?.match(/language-(\w+)/);
    if (lm) {
      const b = document.createElement("span");
      b.className = "lang-badge";
      b.textContent = lm[1];
      pre.appendChild(b);
    }
    const btn = document.createElement("button");
    btn.className = "copy-btn";
    btn.textContent = "Copy";
    btn.onclick = () => {
      navigator.clipboard.writeText(c?.textContent || pre.textContent);
      btn.textContent = "Copied!";
      setTimeout(() => (btn.textContent = "Copy"), 1500);
    };
    pre.appendChild(btn);
  });
}

function attachMediaHandlers(scope) {
  scope.querySelectorAll("img").forEach((img) => {
    img.classList.add("tool-image");
    img.onclick = () => showImageModal(img.src);
  });
}

// Full render: re-parses the whole segment and runs the heavy
// post-processing (mermaid, SmartUI). Used at turn boundaries —
// NOT per stream chunk (see renderAssistantStreaming).
function renderAssistantText() {
  const body = ensureTextSegment(),
    s = getActiveState();
  const stick = beginStick(); // pre-mutation proximity
  s._streamCache = null; // drop any incremental streaming state
  body.innerHTML = renderMarkdown(s.currentText);
  attachCodeCopyButtons(body);
  attachMediaHandlers(body);
  // Render a Mermaid diagram
  renderMermaidBlocks(body);
  // SmartUI: ```smartui fence'lerini zengin bileşenlere çevir
  if (window.SmartUI) window.SmartUI.render(body);
  endStick(stick);
}

// ── rAF-coalesced streaming renderer (shortlist item 2) ──
// Per assistant_chunk we only mark dirty; at most ONE render runs per
// animation frame. Heavy work is tail-only: text already past the
// fence-aware settle boundary lives in immutable ".stream-segment"
// divs (parsed once, copy buttons attached once, never re-highlighted);
// only the still-growing tail (".stream-tail") is re-parsed per frame.
// Mermaid + SmartUI stay out of the hot path and run in the full
// render at segment/turn boundaries.
const streamScheduler = SU
  ? SU.createRenderScheduler((cb) => requestAnimationFrame(cb))
  : null;

function requestStreamRender() {
  if (streamScheduler) {
    streamScheduler.request(renderAssistantStreaming);
    return;
  }
  renderAssistantStreaming(); // fallback: synchronous (StreamUX missing)
}

function cancelStreamRender() {
  if (streamScheduler) streamScheduler.cancel();
}

// Synchronously run any pending frame render, then do a FULL render
// of the segment (mermaid + SmartUI included) — exactly once. Called
// at tool_use / result / error so the final DOM never misses a tail.
function flushStreamSegment() {
  const s = getActiveState();
  cancelStreamRender();
  // P1-4: key on TEXT, not on _streamCache — the cache only exists after
  // the first rendered frame, and a fast turn or a background tab (rAF
  // paused) can reach result/error before any frame fired. With text
  // pending we must full-render; with no text there is nothing to show.
  if (s.currentText) renderAssistantText();
  endThinkingPulse(s);
}

// Remove live-stream affordances (caret, thinking pulse) from a
// finished/aborted assistant message.
function endStreamAffordance(s) {
  cancelStreamRender();
  clearStreamAffordances(s);
}

/** The half scoped to one tab's own nodes: safe from a background tab's frame. */
function clearStreamAffordances(s) {
  endThinkingPulse(s);
  const root = s.currentAssistantEl;
  if (!root) return;
  root
    .querySelectorAll(".stream-tail.is-streaming")
    .forEach((el) => el.classList.remove("is-streaming"));
}

function endThinkingPulse(s) {
  if (s?._thinkingEl) s._thinkingEl.classList.remove("is-thinking");
}

// Per-frame streaming render of the active tab's current segment.
function renderAssistantStreaming() {
  const s = getActiveState();
  // P0-1: gate ONLY on isStreaming. `_currentTextEl` is never created in
  // the live path (sendMessage() nulls it; assistant_chunk only appends
  // text), so gating on it here meant the first frame could never run
  // ensureTextSegment() → nothing ever rendered. The first frame creates
  // the segment itself.
  if (!s.isStreaming) return; // aborted / turn ended
  const body = ensureTextSegment();
  const text = s.currentText;
  let cache = s._streamCache;
  // I1 (defensive): a reset path that cleared currentText without nulling
  // the cache leaves settledIdx past the text end — rebuild from zero.
  if (cache && text.length < cache.settledIdx) cache = null;
  if (!cache || cache.body !== body) {
    cache = s._streamCache = {
      body,
      settledIdx: 0,
      tailDiv: null,
      tailText: null,
    };
  }
  const msgEl = getActiveMsgEl();
  const stick = beginStick(); // pre-mutation proximity

  // 1) Settle: move newly final text into its own immutable div.
  const settleIdx = SU ? SU.findSettleIndex(text) : 0;
  if (settleIdx > cache.settledIdx) {
    const seg = document.createElement("div");
    seg.className = "stream-segment";
    seg.innerHTML = renderMarkdown(text.slice(cache.settledIdx, settleIdx));
    attachCodeCopyButtons(seg);
    attachMediaHandlers(seg);
    // P0-2: the settled slice INCLUDES what the old tail div displayed;
    // leaving it attached would duplicate that text forever. Take its
    // place first (insertBefore with a detached ref would throw), then
    // remove the orphan.
    const orphanTail = cache.tailDiv;
    body.insertBefore(seg, orphanTail);
    orphanTail?.remove();
    cache.settledIdx = settleIdx;
    cache.tailDiv = null;
    cache.tailText = null;
  }

  // 2) Tail: re-parse only the still-growing region (last paragraph
  //    and/or the still-open code fence).
  const tail = text.slice(cache.settledIdx);
  if (cache.tailText !== tail) {
    if (!cache.tailDiv) {
      cache.tailDiv = document.createElement("div");
      cache.tailDiv.className = "stream-tail";
      body.appendChild(cache.tailDiv);
    }
    streamTailPlainRender = true;
    try {
      cache.tailDiv.innerHTML = renderMarkdown(tail);
    } finally {
      streamTailPlainRender = false;
    }
    cache.tailText = tail;
  }

  // 3) Live affordance: blinking caret at the end of the tail.
  if (cache.tailDiv) cache.tailDiv.classList.add("is-streaming");

  // 4) Stick-to-bottom (post-mutation).
  if (stick) {
    hideJumpPill();
    stickScroll(msgEl);
  } else {
    showJumpPill();
  }
}

function addToolCall(toolName, input, toolUseId) {
  const s2 = getActiveState();
  const stick = beginStick();
  // Flush current text segment before inserting tool
  if (s2._currentTextEl) {
    s2._currentTextEl = null;
  }
  const body = ensureAssistantMessage(),
    d = document.createElement("details");
  d.className = "tool-call";
  let s = toolName;
  const inp = typeof input === "object" && input ? input : {};
  if (toolName === "Bash" && inp.command) s = "$ " + inp.command;
  else if (["FileRead", "Read"].includes(toolName) && inp.file_path)
    s = "\u{1F4C4} " + inp.file_path;
  else if (["FileWrite", "Write"].includes(toolName) && inp.file_path)
    s = "\u270F\uFE0F " + inp.file_path;
  else if (["FileEdit", "Edit"].includes(toolName) && inp.file_path)
    s = "\u270E " + inp.file_path;
  else if (toolName === "GrepTool" && inp.pattern)
    s = "\u{1F50D} /" + inp.pattern + "/";
  else if (toolName === "GlobTool" && inp.pattern)
    s = "\u{1F4C2} " + inp.pattern;
  else if (toolName === "WebSearchTool" && inp.query)
    s = '\u{1F50E} "' + inp.query + '"';
  else if (toolName === "WebFetchTool" && inp.url) s = "\u{1F310} " + inp.url;
  else if (toolName === "AgentTool" && inp.prompt)
    s = "\u{1F916} " + inp.prompt;
  d.innerHTML =
    "<summary>\u26A1 " +
    esc(s) +
    '</summary><div class="tool-body" id="tool-' +
    esc(toolUseId) +
    '">Running\u2026</div>';
  body.appendChild(d);
  getActiveState().pendingTools.set(toolUseId, {
    name: toolName,
    input: inp,
    el: d,
  });
  endStick(stick);
}

function addToolResult(toolUseId, output, isError) {
  const st = getActiveState(),
    tool = st.pendingTools.get(toolUseId);
  const stick = beginStick();
  st.pendingTools.delete(toolUseId);
  const el = tool?.el?.querySelector(".tool-body");
  if (!el) return;
  const name = tool?.name || "",
    inp = tool?.input || {},
    cls = isError ? "tool-result-err" : "tool-result-ok",
    pfx = isError ? "\u2717 " : "\u2713 ";
  // WebSearch links
  if (
    ["WebSearchTool", "Search"].includes(name) &&
    !isError &&
    typeof output === "object" &&
    output
  ) {
    const r = output.results || [];
    if (r.length) {
      el.className = "tool-body tool-result-ok";
      el.innerHTML = r
        .slice(0, 8)
        .map(
          (x) =>
            '<div style="margin-bottom:6px"><a href="' +
            esc(x.url) +
            '" target="_blank" style="color:var(--blue)">' +
            esc(x.title) +
            '</a><br><span style="font-size:11px;color:var(--text-dim)">' +
            esc((x.snippet || "").slice(0, 120)) +
            "</span></div>",
        )
        .join("");
      endStick(stick);
      return;
    }
  }
  // Images — multiple formats
  // Case 1: Top-level image (ImageGenTool): {type:"image", source:{type:"base64", media_type:"...", data:"..."}}
  if (
    typeof output === "object" &&
    output &&
    output.type === "image" &&
    output.source &&
    output.source.data
  ) {
    el.className = "tool-body";
    el.innerHTML = "";
    const ie = document.createElement("img");
    ie.src =
      "data:" +
      (output.source.media_type || "image/png") +
      ";base64," +
      output.source.data;
    ie.className = "tool-image";
    ie.onclick = () => showImageModal(ie.src);
    el.appendChild(ie);
    if (output.prompt) {
      const cap = document.createElement("div");
      cap.style.cssText = "font-size:11px;color:var(--text-dim);margin-top:4px";
      cap.textContent = output.prompt;
      el.appendChild(cap);
    }
    endStick(stick);
    return;
  }
  // Case 2: Content array (MCP format): {content:[{type:"image", data:"...", mimeType:"..."}]}
  if (typeof output === "object" && output && Array.isArray(output.content)) {
    const imgs = output.content.filter(
      (c) => c?.type === "image" && (c?.data || c?.source?.data),
    );
    if (imgs.length) {
      el.className = "tool-body";
      el.innerHTML = "";
      for (const i of imgs) {
        const ie = document.createElement("img");
        if (i.source && i.source.data)
          ie.src =
            "data:" +
            (i.source.media_type || "image/png") +
            ";base64," +
            i.source.data;
        else
          ie.src = "data:" + (i.mimeType || "image/png") + ";base64," + i.data;
        ie.className = "tool-image";
        ie.onclick = () => showImageModal(ie.src);
        el.appendChild(ie);
      }
      endStick(stick);
      return;
    }
  }
  // Case 3: Top-level MCP image: {type:"image", data:"...", mimeType:"..."}
  if (
    typeof output === "object" &&
    output &&
    output.type === "image" &&
    output.data
  ) {
    el.className = "tool-body";
    el.innerHTML = "";
    const ie = document.createElement("img");
    ie.src =
      "data:" + (output.mimeType || "image/png") + ";base64," + output.data;
    ie.className = "tool-image";
    ie.onclick = () => showImageModal(ie.src);
    el.appendChild(ie);
    endStick(stick);
    return;
  }
  // Generic text
  let text = "";
  if (typeof output === "string") text = output;
  else if (typeof output === "object" && output) {
    if (name === "Bash") text = output.output || output.stdout || "";
    else if (["FileRead", "Read"].includes(name))
      text =
        (output.lines_read || output.total_lines || "?") +
        " lines from " +
        (output.file_path || "");
    else if (["FileWrite", "Write"].includes(name))
      text =
        (output.file_path || "") +
        " (" +
        (output.bytes_written || "?") +
        " bytes)";
    else if (name === "GrepTool")
      text = (output.matches || []).length + " matches";
    else if (name === "GlobTool") text = (output.files || []).length + " files";
    else if (name === "AgentTool") text = output.result || "done";
    else
      text =
        output.output ||
        output.stdout ||
        output.content ||
        output.result ||
        JSON.stringify(output).slice(0, 500);
  }
  el.className = "tool-body " + cls;
  el.textContent = pfx + text;
  endStick(stick);
}

function addStatsBar(result) {
  const stick = beginStick();
  const s = getActiveState();
  if (!s.currentAssistantEl) return;
  const bar = document.createElement("div");
  bar.className = "stats-bar";
  if (s.toolCount > 0)
    bar.innerHTML +=
      '<span class="stat stat-tools">\u26A1 ' +
      s.toolCount +
      " tool" +
      (s.toolCount > 1 ? "s" : "") +
      "</span>";
  if (
    result.usage &&
    (result.usage.input_tokens > 0 || result.usage.output_tokens > 0)
  )
    bar.innerHTML +=
      '<span class="stat stat-tokens">\u2191' +
      fmtTok(result.usage.input_tokens) +
      " \u2193" +
      fmtTok(result.usage.output_tokens) +
      "</span>";
  if (result.total_cost_usd > 0)
    bar.innerHTML +=
      '<span class="stat stat-cost">$' +
      result.total_cost_usd.toFixed(4) +
      "</span>";
  if (s.queryStartTime > 0)
    bar.innerHTML +=
      '<span class="stat">' +
      ((Date.now() - s.queryStartTime) / 1000).toFixed(1) +
      "s</span>";
  s.currentAssistantEl.appendChild(bar);
  endStick(stick);
}

function addPermissionRequest(toolName, input, toolUseId, targetPath) {
  const s3 = getActiveState();
  const stick = beginStick();
  if (s3._currentTextEl) s3._currentTextEl = null;
  const body = ensureAssistantMessage(),
    div = document.createElement("div");
  div.className = "permission-dialog";
  // Assertive: this card blocks the turn until it is answered, and the
  // transcript it lands in is muted while a turn streams (see setBusy).
  div.setAttribute("role", "alert");
  const ps = Object.entries(input || {})
    .slice(0, 3)
    .map(([k, v]) => k + "=" + String(v).slice(0, 40))
    .join(", ");
  div.innerHTML =
    '<div class="perm-title">\u26A0 Permission: ' +
    esc(toolName) +
    "</div>" +
    (targetPath
      ? '<div style="color:var(--warning);margin-bottom:4px;font-size:12px">\uD83C\uDFAF ' +
        esc(targetPath) +
        " (outside project dirs)</div>"
      : "") +
    '<div style="color:var(--text-dim);margin-bottom:8px;font-size:12px">' +
    esc(ps) +
    '</div><button class="allow" data-d="allow">Allow</button> <button class="allow" data-d="allow_always">Always</button> <button class="deny" data-d="deny">Deny</button>';
  div.querySelectorAll("button").forEach((b) => {
    b.onclick = () => {
      const w = getActiveWs();
      // Same shape as the trust card: with no socket there is nothing to
      // answer and nothing to re-arm, and the card must not claim it was sent.
      if (!w) return;
      w.send(
        JSON.stringify({
          action: "permission",
          tool_use_id: toolUseId,
          decision: b.dataset.d,
          // No rule from the browser (#468): the gateway derives any
          // durable rule from the daemon's own pending request.
        }),
      );
      div.innerHTML =
        '<div style="color:var(--text-dim)">\u26A0 ' +
        esc(toolName) +
        ": " +
        b.dataset.d +
        "</div>";
      // Re-armed from the turn state, not by assumption: the trust card arrives
      // on a fresh connection with no turn in flight, where an unconditional
      // mute would leave the log busy with no terminal event to release it.
      window.KervanA11y?.setBusy(getActiveState().queryStartTime > 0);
    };
  });
  // Unmuted before the card lands: an aria-busy ancestor defers its alert, and
  // nothing streams while this question is open.
  window.KervanA11y?.setBusy(false);
  body.appendChild(div);
  endStick(stick);
}

// ── Workspace trust card (Phase 2) ──
// Shown only when the daemon's trust gate is ENABLED and refused this tab's
// workspace (shadow mode never sends trustCard). The operator grants
// full/read-only — an authenticated trust.add with via="web" — or denies.
// The grant is a persistent global-config entry; the decision is always an
// explicit click, never a timeout default.
//
// Identity of the workspace a card is asking about. A reconnect re-ask for
// the SAME workspace must replace its card instead of stacking another one
// (#435: one failed grant used to leave a fresh card per 1.5 s reconnect).
function trustCardKey(data) {
  return String(data?.path_sha256 || data?.canonical_path || data?.cwd || "");
}

function addTrustCard(data) {
  const s3 = getActiveState();
  const stick = beginStick();
  if (s3._currentTextEl) s3._currentTextEl = null;
  const body = ensureAssistantMessage(),
    div = document.createElement("div");
  div.className = "permission-dialog trust-dialog";
  div.setAttribute("role", "alert"); // blocks everything until answered
  div.dataset.wsKey = trustCardKey(data);
  // One card per workspace: drop the previous ask for this same workspace.
  [...body.querySelectorAll(".trust-dialog")]
    .find((el) => el.dataset.wsKey === div.dataset.wsKey)
    ?.remove();
  const sha = String(data?.path_sha256 || "").slice(0, 12);
  div.innerHTML =
    '<div class="perm-title">\u{1F6E1}\uFE0F Workspace trust required</div>' +
    '<div style="color:var(--text-dim);margin-bottom:8px;font-size:12px">' +
    "Kervan can read and write files in this folder, run commands, access the network, and start agent teams.</div>" +
    '<div style="margin-bottom:4px;font-size:12px">\uD83D\uDCC2 <code>' +
    esc(data?.canonical_path || data?.cwd || "") +
    "</code></div>" +
    (sha
      ? '<div style="color:var(--text-dim);margin-bottom:8px;font-size:11px">sha256: ' +
        esc(sha) +
        "\u2026</div>"
      : "") +
    '<button class="allow" data-d="full">Trust this workspace</button> ' +
    '<button class="allow" data-d="read-only">Read-only</button> ' +
    '<button class="deny" data-d="deny">Deny</button>';
  div.querySelectorAll("button").forEach((b) => {
    b.onclick = () => {
      const w = getActiveWs();
      if (!w) return;
      // One-shot: a second click must never send a second decision — the
      // card resolves exactly once (the daemon parks one choice per card).
      if (div.dataset.decided === "1") return;
      div.dataset.decided = "1";
      div.querySelectorAll("button").forEach((x) => {
        x.disabled = true;
      });
      w.send(JSON.stringify({ action: "trustDecision", choice: b.dataset.d }));
      div.innerHTML =
        '<div style="color:var(--text-dim)">\u{1F6E1}\uFE0F Workspace trust: ' +
        esc(b.dataset.d) +
        " sent\u2026</div>";
      // Derived, not assumed: see addPermissionRequest.
      window.KervanA11y?.setBusy(getActiveState().queryStartTime > 0);
    };
  });
  // Unmuted before the card lands: an aria-busy ancestor defers its alert, and
  // nothing streams while this question is open.
  window.KervanA11y?.setBusy(false);
  body.appendChild(div);
  endStick(stick);
}

function handleTrustGranted(data) {
  addSystemMessage(
    "\u{1F6E1}\uFE0F Workspace trusted (" +
      esc(String(data?.scope || "")) +
      "). Reloading\u2026",
  );
  setTimeout(() => location.reload(), 900);
}

function showTrustDenied() {
  addSystemMessage(
    "\u26D4\uFE0F Workspace trust denied \u2014 this tab stays closed to the agent. " +
      "Grant from the host later with <code>kervan trust add &lt;path&gt;</code>.",
  );
}

// A failed grant is a VISIBLE outcome, not a silent reconnect loop (#435):
// render the reason plus the host-side remediation in the transcript.
function showTrustError(data) {
  const remediation = String(data?.remediation || "");
  addSystemMessage(
    "\u26A0\uFE0F " +
      esc(String(data?.message || "Workspace trust grant failed")) +
      (remediation
        ? '<div style="color:var(--text-dim);margin-top:4px">' +
          esc(remediation) +
          "</div>"
        : ""),
  );
}

function addSystemMessage(html) {
  const stick = beginStick();
  const el = document.createElement("div");
  el.className = "msg assistant";
  el.innerHTML =
    '<div class="msg-header">System</div><div class="msg-body">' +
    html +
    "</div>";
  appendMessageRow(el);
  endStick(stick);
}
// Projects & WebSocket per tab
function loadProjects() {
  const w = getActiveWs();
  if (w?.readyState === 1)
    w.send(JSON.stringify({ action: "rpc", method: "projectsList" }));
}

function renderProjects(projects) {
  projectListEl.innerHTML = "";
  // Pinned Home HQ entry
  const homeDiv = document.createElement("div");
  const isHomeActive =
    activeTab === "__home__" ||
    activeTab === "__default__" ||
    tabs.get(activeTab)?.state?.sessionId === "home";
  homeDiv.className = "project-item" + (isHomeActive ? " active" : "");
  homeDiv.dataset.cwd = "__home__";
  homeDiv.innerHTML =
    '<div class="proj-name">🏠 Home HQ</div><div class="proj-path">Central Orchestrator</div>';
  homeDiv.onclick = () => openHome();
  projectListEl.appendChild(homeDiv);

  for (const p of projects) {
    if (p.id === "home") continue;
    const div = document.createElement("div");
    div.className = "project-item" + (p.cwd === activeTab ? " active" : "");
    div.dataset.cwd = p.cwd;
    const sp = p.cwd.length > 28 ? "\u2026" + p.cwd.slice(-27) : p.cwd;
    div.innerHTML =
      '<div class="proj-name">' +
      esc(p.description) +
      '</div><div class="proj-path">' +
      esc(sp) +
      "</div>";
    div.onclick = () => openProject(p);
    projectListEl.appendChild(div);
  }
}

function openHome() {
  for (const [tCwd, t] of tabs.entries()) {
    if (
      t.state.sessionId === "home" ||
      tCwd === "__default__" ||
      tCwd === "__home__"
    ) {
      activateTab(tCwd);
      return;
    }
  }
  createTab("__home__", "🏠 Home HQ");
  activateTab("__home__"); // activation connects: see reviveIfDead
}

function openProject(p) {
  // If tab already exists, just activate it
  if (tabs.has(p.cwd)) {
    activateTab(p.cwd);
    return;
  }
  // Create new tab; activation connects it
  createTab(p.cwd, p.description);
  activateTab(p.cwd);
}

let currentDiffText = "";

function showDiffPreview(title, diffText) {
  const panel = $("diff-panel");
  const titleEl = $("diff-title");
  const bodyEl = $("diff-content");
  if (!panel || !titleEl || !bodyEl) return;

  currentDiffText = diffText || "";
  titleEl.textContent = title || "📄 Diff Preview";
  bodyEl.innerHTML = "";

  const lines = currentDiffText.split("\n");
  lines.forEach((line) => {
    const lineEl = document.createElement("div");
    lineEl.className = "diff-line";
    if (line.startsWith("+") && !line.startsWith("+++")) {
      lineEl.classList.add("diff-line-add");
    } else if (line.startsWith("-") && !line.startsWith("---")) {
      lineEl.classList.add("diff-line-del");
    } else if (line.startsWith("@@")) {
      lineEl.classList.add("diff-line-hunk");
    } else if (
      line.startsWith("diff ") ||
      line.startsWith("index ") ||
      line.startsWith("---") ||
      line.startsWith("+++")
    ) {
      lineEl.classList.add("diff-line-meta");
    }
    lineEl.textContent = line || " ";
    bodyEl.appendChild(lineEl);
  });

  panel.classList.remove("hidden");
}

$("btn-close-diff")?.addEventListener("click", () => {
  $("diff-panel")?.classList.add("hidden");
});

$("btn-copy-diff")?.addEventListener("click", () => {
  if (currentDiffText) {
    navigator.clipboard.writeText(currentDiffText).then(() => {
      const btn = $("btn-copy-diff");
      if (btn) {
        const old = btn.textContent;
        btn.textContent = "✓ Copied!";
        setTimeout(() => (btn.textContent = old), 1500);
      }
    });
  }
});

function connectTab(cwd) {
  const tab = tabs.get(cwd);
  if (!tab) return;
  if (tab.ws) {
    try {
      tab.ws.close();
    } catch {}
    tab.ws = null;
  }
  if (typeof tab.reconnectAttempts !== "number") tab.reconnectAttempts = 0;
  // Null it, not just clear it: `activateTab` treats a pending timer as "a
  // retry is already scheduled" and a stale handle would read as pending
  // forever after the budget was spent.
  clearTimeout(tab.reconnectTimer);
  tab.reconnectTimer = null;

  const isDefault = cwd === "__default__";
  const isHome = cwd === "__home__";
  const token = RC?.resolveToken() || "";

  const wsParams = new URLSearchParams();
  if (isHome) {
    wsParams.set("session", "home");
  } else if (!isDefault) {
    wsParams.set("cwd", cwd);
  }
  if (token) wsParams.set("token", token);
  const qs = wsParams.toString();
  const wsUrl =
    (location.protocol === "https:" ? "wss:" : "ws:") +
    "//" +
    location.host +
    "/" +
    (qs ? "?" + qs : "");
  const w = new WebSocket(wsUrl);
  tab.ws = w;
  tab.wsOpened = false;
  w.onopen = () => {
    // A socket replaced by a newer connectTab() still fires its own events;
    // without this guard an old socket's close schedules a reconnect that
    // fights the live one and inflates reconnectAttempts on every tab switch.
    if (tab.ws !== w) return;
    tab.wsOpened = true;
    tab.reconnectAttempts = 0;
    window.dispatchEvent(new Event("kervan:connected"));
    if (activeTab === cwd || isDefault || isHome)
      setStatus("Connected", "connected");
  };
  w.onmessage = (evt) => {
    if (tab.ws !== w) return;
    const msg = JSON.parse(evt.data);
    // SmartUI live-data yanıtları → renderer
    if (msg.type === "data") {
      window.dispatchEvent(new CustomEvent("smartui:data", { detail: msg }));
    }
    // SmartUI form round-trip: acks flow back for the inline feedback fold
    if (msg.type === "formAck") {
      window.dispatchEvent(
        new CustomEvent("smartui:form-ack", { detail: msg }),
      );
    }
    if ((isDefault || isHome) && msg.type === "init") {
      const isHomeSession = msg.data?.session_id === "home";
      if (isHomeSession) {
        if (cwd === "__default__") {
          tabs.delete("__default__");
          tab.cwd = "__home__";
          tabs.set("__home__", tab);
          activeTab = "__home__";
        }
        tab.label = "🏠 Home HQ";
      } else {
        const realCwd = msg.cwd || cwd;
        if (realCwd !== cwd) {
          tabs.delete(cwd);
          tab.cwd = realCwd;
          tabs.set(realCwd, tab);
          activeTab = realCwd;
        }
        tab.label = realCwd.split("/").pop() || realCwd;
      }
      renderTabBar();
    }
    const rpcErr = window.KervanRpcErrorGuard?.rpcResultError(msg);
    if (rpcErr) {
      showRpcError(rpcErr);
      return;
    }
    handleTabMessage(tab, msg);
  };
  w.onclose = async () => {
    if (tab.ws !== w) return;
    if (!tab.wsOpened && token) {
      // A refused handshake is unreadable to the page, so probe the
      // token-gated route: a dead token gives up, anything else retries.
      const probe = await fetch("/api/auth", {
        headers: { Authorization: "Bearer " + token },
      }).catch(() => null);
      // A newer connectTab may have replaced this socket while we probed; the
      // resumed handler must not touch the live tab.
      if (tab.ws !== w) return;
      const unauth = probe?.status === 401;
      if (unauth) {
        try {
          sessionStorage.removeItem("kervan_web_token");
        } catch {}
        // The retry control re-enters connectTab, which prompts for a token
        // when sessionStorage is empty — a real recovery path, not a dead end.
        if (activeTab === tab.cwd)
          RC?.offerManualReconnect(() => connectTab(tab.cwd), "Auth failed");
        return;
      }
    }
    // Cap + jitter + the operator-facing retry control all live in
    // reconnect.js; a spent budget returns null and the status line is armed.
    const plan = RC?.handleDrop(tab, {
      isActive: activeTab === tab.cwd,
      setStatus,
      onRetry: () => connectTab(tab.cwd),
    });
    if (plan)
      tab.reconnectTimer = setTimeout(() => connectTab(tab.cwd), plan.delayMs);
    else tab.reconnectTimer = null;
  };
  w.onerror = () => {
    if (tab.ws !== w) return;
    if (activeTab === tab.cwd) setStatus("Error", "error");
  };
}
// Search
let searchDebounce = null;
searchInput.addEventListener("input", () => {
  clearTimeout(searchDebounce);
  const q = searchInput.value.trim();
  if (!q) {
    searchOverlay.classList.add("hidden");
    return;
  }
  searchDebounce = setTimeout(() => {
    // Search frontend DOM
    const hits = [],
      container = getActiveMsgEl();
    container.querySelectorAll(".msg").forEach((el) => {
      const t = el.textContent || "",
        idx = t.toLowerCase().indexOf(q.toLowerCase());
      if (idx >= 0)
        hits.push({
          el,
          role: el.classList.contains("user") ? "You" : "Kervan",
          snippet: t.slice(Math.max(0, idx - 30), idx + q.length + 50),
          query: q,
        });
    });
    // Also search backend session history
    const w = getActiveWs();
    if (w?.readyState === 1)
      w.send(
        JSON.stringify({
          action: "rpc",
          method: "searchHistory",
          params: { query: q, max_results: 20 },
        }),
      );
    // A hit list that silently starts mid-conversation is worse than one that
    // names the gap (#721).
    const trimNote = container.querySelector(".transcript-trimmed")
      ? '<div style="padding:8px 10px;color:var(--text-dim)">Earlier messages ' +
        "are not kept in this window — any session-history matches the " +
        "daemon returns are listed after the in-page ones.</div>"
      : "";
    searchResults.innerHTML =
      trimNote +
      (hits.length
        ? hits
            .map(
              (h, i) =>
                '<div class="search-hit" data-idx="' +
                i +
                '"><div class="hit-role">' +
                esc(h.role) +
                '</div><div class="hit-text">' +
                esc(h.snippet).replace(
                  new RegExp(escapeRegExp(esc(h.query)), "gi"),
                  (m) => "<mark>" + m + "</mark>",
                ) +
                "</div></div>",
            )
            .join("")
        : '<div style="padding:20px;color:var(--text-dim)">No results</div>');
    searchResults.querySelectorAll(".search-hit").forEach((el, i) => {
      el.onclick = () => {
        hits[i].el.scrollIntoView({
          behavior: prefersReducedMotion() ? "auto" : "smooth",
          block: "center",
        });
        hits[i].el.style.outline = "2px solid var(--accent)";
        setTimeout(() => (hits[i].el.style.outline = ""), 2000);
        searchOverlay.classList.add("hidden");
        searchInput.value = "";
      };
    });
    searchOverlay.classList.remove("hidden");
  }, 300);
});
$("search-close").onclick = () => {
  searchOverlay.classList.add("hidden");
  searchInput.value = "";
};

// ═══════════════════════════════════════════════════════════════
// Image upload
// ═══════════════════════════════════════════════════════════════
uploadBtn.addEventListener("click", () => imageInput.click());
imageInput.addEventListener("change", () => {
  const files = Array.from(imageInput.files || []);
  if (!files.length) return;
  let loaded = 0;
  for (const file of files) {
    if (!file.type.startsWith("image/")) continue;
    const reader = new FileReader();
    reader.onload = (e) => {
      const dataUrl = e.target.result;
      const base64 = dataUrl.split(",")[1];
      pendingImages.push({ file, dataUrl, mediaType: file.type, base64 });
      renderImagePreview();
    };
    reader.readAsDataURL(file);
  }
  imageInput.value = ""; // reset so same file can be re-selected
});

function renderImagePreview() {
  imagePreviewEl.innerHTML = "";
  if (!pendingImages.length) {
    imagePreviewEl.style.display = "none";
    return;
  }
  imagePreviewEl.style.display = "flex";
  pendingImages.forEach((img, idx) => {
    const wrap = document.createElement("div");
    wrap.className = "preview-thumb-wrap";
    const thumb = document.createElement("img");
    thumb.className = "preview-thumb";
    thumb.src = img.dataUrl;
    thumb.title = img.file.name || "image";
    const del = document.createElement("button");
    del.className = "preview-thumb-del";
    del.textContent = "✕";
    del.title = "Remove attachment";
    del.onclick = () => {
      pendingImages.splice(idx, 1);
      renderImagePreview();
    };
    wrap.appendChild(thumb);
    wrap.appendChild(del);
    imagePreviewEl.appendChild(wrap);
  });
}

// Build attachments array from pending images and documents
function buildAttachments() {
  const attachments = [];
  for (const img of pendingImages) {
    attachments.push({
      type: "image",
      source: { type: "base64", media_type: img.mediaType, data: img.base64 },
    });
  }
  for (const doc of pendingDocuments) {
    attachments.push({
      type: "document",
      source: { type: "base64", media_type: doc.mediaType, data: doc.base64 },
    });
  }
  return attachments.length ? attachments : undefined;
}

function clearPendingImages() {
  pendingImages = [];
  renderImagePreview();
}

// ═══════════════════════════════════════════════════════════════
// Document upload
// ═══════════════════════════════════════════════════════════════
const MAX_DOC_SIZE = 10 * 1024 * 1024; // 10MB
const ALLOWED_DOC_TYPES = {
  "application/pdf": "application/pdf",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
};

function getDocMediaType(file) {
  if (file.type && ALLOWED_DOC_TYPES[file.type]) return file.type;
  const ext = file.name.split(".").pop().toLowerCase();
  if (ext === "pdf") return "application/pdf";
  if (ext === "docx")
    return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
  return null;
}

function formatFileSize(bytes) {
  if (bytes < 1024) return bytes + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
  return (bytes / (1024 * 1024)).toFixed(1) + " MB";
}

docUploadBtn.addEventListener("click", () => docInput.click());
docInput.addEventListener("change", () => {
  const files = Array.from(docInput.files || []);
  if (!files.length) return;
  for (const file of files) {
    const mediaType = getDocMediaType(file);
    if (!mediaType) {
      alert(
        "Unsupported file type: " +
          file.name +
          "\nOnly PDF and DOCX are accepted.",
      );
      continue;
    }
    if (file.size > MAX_DOC_SIZE) {
      alert(
        "File too large: " +
          file.name +
          " (" +
          formatFileSize(file.size) +
          ")\nThe limit is 10 MB.",
      );
      continue;
    }
    const reader = new FileReader();
    reader.onload = (e) => {
      const arrayBuffer = e.target.result;
      const bytes = new Uint8Array(arrayBuffer);
      let binary = "";
      for (let i = 0; i < bytes.length; i++)
        binary += String.fromCharCode(bytes[i]);
      const base64 = btoa(binary);
      pendingDocuments.push({ file, mediaType, base64 });
      renderDocPreview();
    };
    reader.readAsArrayBuffer(file);
  }
  docInput.value = "";
});

function renderDocPreview() {
  docPreviewEl.innerHTML = "";
  if (!pendingDocuments.length) {
    docPreviewEl.style.display = "none";
    return;
  }
  docPreviewEl.style.display = "flex";
  pendingDocuments.forEach((doc, idx) => {
    const wrap = document.createElement("div");
    wrap.className = "preview-doc-wrap";
    const icon = document.createElement("span");
    icon.className = "preview-doc-icon";
    icon.textContent = doc.mediaType === "application/pdf" ? "📕" : "📘";
    const info = document.createElement("span");
    info.className = "preview-doc-info";
    info.textContent =
      doc.file.name + " (" + formatFileSize(doc.file.size) + ")";
    const del = document.createElement("button");
    del.className = "preview-thumb-del";
    del.textContent = "✕";
    del.title = "Remove attachment";
    del.onclick = () => {
      pendingDocuments.splice(idx, 1);
      renderDocPreview();
    };
    wrap.appendChild(icon);
    wrap.appendChild(info);
    wrap.appendChild(del);
    docPreviewEl.appendChild(wrap);
  });
}

function clearPendingDocuments() {
  pendingDocuments = [];
  renderDocPreview();
}

// ═══════════════════════════════════════════════════════════════
// UI controls
// ═══════════════════════════════════════════════════════════════
function setBusy(b) {
  // Mute the transcript's live region while tokens stream (see a11y.js).
  window.KervanA11y?.setBusy(b);
  btnSend.classList.toggle("hidden", b);
  btnAbort.classList.toggle("hidden", !b);
  // The daemon rejects mid-turn compaction ("session busy") — say so up
  // front instead of letting the RPC fail.
  btnCompact.disabled = b;
  inputEl.disabled = b;
  if (!b) inputEl.focus();
}

// SmartUI actionable butonlar → chat input + gönder
window.addEventListener("smartui:send", (e) => {
  try {
    inputEl.value = String(e.detail ?? "");
    sendMessage();
  } catch (err) {
    console.error("smartui:send", err);
  }
});

// SmartUI live-data RPC köprüsü: dataset isteklerini aktif WS üzerinden taşı
window.addEventListener("smartui:rpc", (e) => {
  try {
    const m = e.detail || {};
    const w = getActiveWs();
    if (!w || w.readyState !== 1 || !m.id) return;
    w.send(JSON.stringify(m));
  } catch (err) {
    console.error("smartui:rpc", err);
  }
});

// SmartUI form round-trip köprüsü: correlated submit — the renderer stamps
// an id and folds the gateway's formAck replies into inline feedback.
// The renderer's envelope is {id, form: <name>, action, values}; the wire
// payload rebuilds the submission object in exactly {form, action, values}
// key order so the gateway forwards a prompt byte-identical to the old
// fire-and-forget `[smartui:form]` path. Without a live transport, fail
// the submission immediately so the form shows the error state instead of
// waiting out its ack timeout.
window.addEventListener("smartui:form", (e) => {
  try {
    const m = e.detail || {};
    const w = getActiveWs();
    if (!w || w.readyState !== 1 || !m.id) {
      window.dispatchEvent(
        new CustomEvent("smartui:form-ack", {
          detail: { id: m.id, ok: false, message: "not connected" },
        }),
      );
      return;
    }
    w.send(
      JSON.stringify({
        action: "form",
        id: m.id,
        form: { form: m.form, action: m.action, values: m.values },
      }),
    );
  } catch (err) {
    console.error("smartui:form", err);
  }
});

function sendMessage() {
  const t = inputEl.value.trim(),
    w = getActiveWs();
  const attachments = buildAttachments();
  if (!t && !attachments) return; // need text or images
  if (!w || w.readyState !== 1) return;
  // Handle slash commands (only if no attachments)
  if (t.startsWith("/") && !attachments) {
    inputEl.value = "";
    inputEl.style.height = "auto";
    if (t === "/compact") {
      w.send(JSON.stringify({ action: "compact" }));
      addSystemMessage("\u{1F5DC}\uFE0F Compacting...");
      return;
    }
    if (t === "/history") {
      w.send(
        JSON.stringify({
          action: "rpc",
          method: "talkTail",
          params: { count: 100 },
        }),
      );
      return;
    }
    if (t === "/clear") {
      clearTranscript();
      return;
    }
    if (t === "/abort") {
      doAbort();
      return;
    }
    if (t === "/health" || t === "/health all") {
      panelBody.dataset.healthAll = t === "/health all" ? "1" : "";
      openPanel(
        "🏥 Tool Health",
        '<div id="panel-health-info" class="panel-empty">Loading...</div>',
      );
      panelRpc("toolHealth");
      return;
    }
    // Unknown command — send as regular message
  }
  const s = getActiveState();
  // One turn at a time from this tab. `setBusy` disables the composer for it, but
  // a `smartui` action button calls this directly — and a second submit would
  // append a user row the daemon then refuses (`session busy`, -32001), reset the
  // live turn's stream state, and leave the answer streaming into a second bubble
  // under a prompt that was never sent.
  if (s.queryStartTime > 0) {
    // Both surfaces, because they cover different readers: the row is where a
    // sighted operator looks (the status line lives in the sidebar, a closed drawer
    // on a phone — closed by this very click on wide layouts), and the status line
    // is the `role=status` live region a screen reader announces.
    addSystemMessage("\u26A0 A turn is running \u2014 abort it before sending");
    setStatus("A turn is running \u2014 abort it before sending", "error");
    return;
  }
  addUserMessage(
    t,
    attachments ? pendingImages.map((i) => i.dataUrl) : undefined,
    attachments
      ? pendingDocuments.map(
          (d) => d.file.name + " (" + formatFileSize(d.file.size) + ")",
        )
      : undefined,
  );
  inputEl.value = "";
  inputEl.style.height = "auto";
  clearPendingImages();
  clearPendingDocuments();
  s.currentText = "";
  s.isStreaming = false;
  s.toolCount = 0;
  s.currentAssistantEl = null;
  s._streamCache = null;
  // A new turn supersedes anything the last one *left* pending: their results
  // will never arrive here, and an unmarked card would read "Running…" forever.
  // No live turn exists at this point (the guard above), so "left" is literal.
  retirePendingTools(s, "Superseded by a new turn");
  s.queryStartTime = Date.now();
  setBusy(true);
  const msg = { action: "submit", prompt: t || "" };
  if (attachments) msg.attachments = attachments;
  w.send(JSON.stringify(msg));
}

inputEl.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    sendMessage();
  }
});
inputEl.addEventListener("input", () => {
  inputEl.style.height = "auto";
  inputEl.style.height = Math.min(inputEl.scrollHeight, 150) + "px";
});
btnSend.onclick = sendMessage;

/**
 * The state a turn ends in, in one place: a `result`, an `error`, and a `submitDone`
 * whose terminal frame never arrived all pass through here. Clear is allowed again
 * the moment `queryStartTime` is 0, so a field left behind is a field the NEXT turn
 * inherits — a stale buffer to append to, a detached node to render into, or
 * `.is-streaming`/`.is-thinking` classes nothing can reach to remove afterwards.
 */
function resetTurnState(s, label) {
  clearStreamAffordances(s);
  s.currentText = "";
  s.thinkingText = "";
  s._thinkingEl = null;
  s._currentTextEl = null;
  s.isStreaming = false;
  s.toolCount = 0;
  s.loopNum = 0;
  s.loopToolCount = 0;
  s.lastStreamType = "";
  s.currentAssistantEl = null;
  s.queryStartTime = 0;
  if (label) retirePendingTools(s, label);
}

/**
 * Retire the tool cards a dead turn leaves behind. Nothing will ever report back,
 * so an unmarked card reads "Running…" for the life of the tab — and, worse,
 * `capTranscriptFor` treats a pending entry as a reason to keep its row.
 */
function retirePendingTools(s, label) {
  // Every caller passes a real tab's state, but this is the one helper reached
  // from `getActiveState()`'s `{}` fallback: throwing here would take the rest of
  // the handler (the "Aborted" row, the wipe) with it.
  if (!s.pendingTools) return;
  for (const tool of s.pendingTools.values()) {
    const body = tool?.el?.querySelector(".tool-body");
    if (!body) continue;
    body.className = "tool-body tool-result-err";
    body.textContent = "\u2717 " + label;
  }
  s.pendingTools.clear();
}

/**
 * Empty the visible transcript, and everything that pointed into it. The tracked
 * calls go with their cards: an entry whose node is detached can never be marked
 * again (every mark writes into limbo) and `capTranscriptFor` keeps paying for a
 * pending lookup that protects nothing.
 *
 * Refused while a turn is live, and not out of politeness: the answer only exists
 * in `currentText`, the daemon keeps streaming into it, and the next chunk
 * re-renders the whole buffer into a fresh bubble — so a mid-turn Clear would
 * delete the question and replay the answer. It would also destroy a permission
 * card the daemon is still blocked on. Abort is the way out of a turn.
 */
function clearTranscript() {
  const s = getActiveState();
  if (s.queryStartTime > 0) {
    // Same two surfaces as the submit refusal, for the same reasons.
    addSystemMessage(
      "\u26A0 A turn is running \u2014 abort it before clearing",
    );
    setStatus("A turn is running \u2014 abort it before clearing", "error");
    return;
  }
  retirePendingTools(s, "Cleared");
  s.currentAssistantEl = null;
  s._currentTextEl = null;
  s._thinkingEl = null;
  s._streamCache = null;
  getActiveMsgEl().innerHTML = "";
}

function doAbort() {
  const w = getActiveWs();
  if (w?.readyState === 1) w.send(JSON.stringify({ action: "abort" }));
  const s = getActiveState();
  // Marked before the "Aborted" row, whose append trims: these rows are dead and
  // must not be protected by a pending entry.
  retirePendingTools(s, "Aborted");
  addSystemMessage("\u26A0 Aborted");
  endStreamAffordance(s);
  s._streamCache = null;
  s.currentText = "";
  s.thinkingText = "";
  s._thinkingEl = null;
  s.isStreaming = false;
  s.toolCount = 0;
  s.currentAssistantEl = null;
  s._currentTextEl = null;
  s.queryStartTime = 0;
  s.loopNum = 0;
  s.loopToolCount = 0;
  s.lastStreamType = "";
  setBusy(false);
}
btnAbort.addEventListener("mousedown", (e) => {
  e.preventDefault();
  e.stopPropagation();
  doAbort();
});

$("btn-compact").onclick = () => {
  const w = getActiveWs();
  if (w?.readyState === 1) w.send(JSON.stringify({ action: "compact" }));
};
$("btn-clear").onclick = clearTranscript;

$("btn-download-md").onclick = () => {
  let md = "# Kervan Conversation\n\n";
  // Say so rather than hand over a file that starts mid-conversation (#721).
  if (getActiveMsgEl().querySelector(".transcript-trimmed")) {
    md +=
      "> Earlier messages are not kept in this window — the History panel " +
      "(#btn-history) lists the session's earlier messages.\n\n";
  }
  getActiveMsgEl()
    .querySelectorAll(".msg")
    .forEach((el) => {
      if (el.classList.contains("user"))
        md += "## You\n\n" + el.textContent + "\n\n";
      else if (el.classList.contains("assistant")) {
        const b = el.querySelector(".msg-body");
        md += "## Kervan\n\n" + (b?.textContent || "") + "\n\n";
      }
    });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([md], { type: "text/markdown" }));
  a.download = "kervan-" + new Date().toISOString().slice(0, 10) + ".md";
  a.click();
};

$("btn-download-pdf").onclick = async () => {
  const c = getActiveMsgEl().cloneNode(true);
  c.style.cssText =
    "background:#1a1a2e;color:#e0e0e0;padding:20px;font-family:monospace";
  await KV.load("html2pdf").catch(() =>
    setStatus("PDF export unavailable — vendor bundle failed", "error"),
  );
  if (typeof html2pdf !== "function") return;
  html2pdf()
    .set({
      margin: 10,
      filename: "kervan-" + new Date().toISOString().slice(0, 10) + ".pdf",
      html2canvas: { scale: 2, backgroundColor: "#1a1a2e" },
      jsPDF: { unit: "mm", format: "a4", orientation: "portrait" },
    })
    .from(c)
    .save();
};

// ═══════════════════════════════════════════════════════════════
// Startup — create initial tab from server's cwd
// ═══════════════════════════════════════════════════════════════
(function init() {
  const initialCwd = "__default__";
  createTab(initialCwd, "Connecting...");
  activateTab(initialCwd); // activation connects: see reviveIfDead
})();

// Helper sub-handlers for handleTabMessage
// #651: pure busy-reconcile decision — the gateway's per-session turn state
// vs the tab's in-memory guess. `serverActive` is tri-state: true/false when
// the init carried `turn_active` (authoritative), undefined from a legacy
// gateway without the field (keep the in-memory guess). `reset` means the
// busy flag was stale: the turn ended while this tab was detached, so the
// caller must also reset the turn's stream fields, not just unlock.
function reconcileTurnAction(serverActive, clientBusy, outcome) {
  if (typeof serverActive !== "boolean")
    return { busy: clientBusy, reset: false };
  // An unreported terminal outcome settles the turn regardless of the
  // active flag: the outcome is recorded only when the owning socket was
  // gone at terminal time, so a reattaching tab that receives both
  // `turn_active: true` and an outcome caught the settle mid-race —
  // trusting the flag alone would go busy and then go deaf when the
  // dispatch's finally drains the taps (adversarial review of #651).
  if (outcome === "result" || outcome === "error")
    return { busy: false, reset: true };
  if (serverActive) return { busy: true, reset: false };
  return { busy: false, reset: clientBusy };
}

// #662: talkTail tools arrive as {name, detail} objects; both the replay cards
// and the inline history block label them through this, never "[object Object]".
function toolLabel(t) {
  return typeof t === "string" ? t : (t && t.name) || "?";
}

// #662: the init-time auto-fetch only replays an empty transcript; with the
// container already populated the tail is dropped instead of appended
// mid-conversation. Explicit /history and the panel keep the inline block.
function historyTailAction(purpose, containerEmpty) {
  return containerEmpty ? "replay" : purpose === "auto" ? "drop" : "inline";
}

function handleTabInitMessage(tab, msg, cwd, s, isActive) {
  s.sessionId = msg.data.session_id || "";
  s.msgCount = msg.data.message_count || 0;
  // #651: reconcile busy against the gateway's server-side turn record.
  // queryStartTime is a client-only guess restored from memory on every
  // render; after a reconnect only the gateway knows whether the session's
  // turn is still live or ended while this tab was detached. A live turn
  // keeps/restores the busy state — the tab is stream-tapped server-side,
  // so output flows and the tapped terminal clears the flag naturally.
  const reconcile = reconcileTurnAction(
    msg.data.turn_active,
    s.queryStartTime > 0,
    msg.data.turn_outcome,
  );
  if (reconcile.reset) {
    // The same reset every terminal uses, with this path's own label; the turn's own
    // start time is kept so the restore below does not restamp a live turn.
    const wasRunning = s.queryStartTime;
    resetTurnState(s, "Turn ended while reconnecting");
    if (isActive() && msg.data.turn_outcome)
      addSystemMessage(
        "\u2139\uFE0F Previous turn " +
          (msg.data.turn_outcome === "error"
            ? "ended with an error"
            : "finished") +
          " while reconnecting.",
      );
  }
  s.queryStartTime = reconcile.busy
    ? wasRunning > 0
      ? wasRunning
      : Date.now()
    : 0;
  if (isActive()) setBusy(reconcile.busy);
  if (isActive()) {
    updateSessionInfo(tab, cwd);
    setStatus("Connected", "connected");
  }
  loadProjects();
  if (tab.ws?.readyState === 1) {
    tab.ws.send(JSON.stringify({ action: "rpc", method: "session.tokens" }));
    // #662: only an empty transcript is restored from the tail (fresh page
    // load / Clear). A populated tab reconnecting mid-conversation must not
    // refetch — that dumped 100 replayed messages into the live chat.
    s.autoTailPending = s.msgCount > 0 && !tab.msgEl.querySelector(".msg");
    if (s.autoTailPending)
      tab.ws.send(
        JSON.stringify({
          action: "rpc",
          method: "talkTail",
          params: { count: 100 },
        }),
      );
  }
}

function handleTabStreamEvent(tab, e, cwd, s, isActive) {
  switch (e.type) {
    case "assistant_chunk": {
      // If we were in thinking mode, finalize the thinking block
      if (s._thinkingEl && s.thinkingText) {
        const summary = s._thinkingEl.querySelector("summary");
        if (summary)
          summary.textContent =
            "\u{1F4AD} Thought (" +
            Math.round(s.thinkingText.length / 4) +
            "tok)";
        endThinkingPulse(s);
        s._thinkingEl = null;
      }
      s.currentText += e.content || "";
      s.isStreaming = true;
      s.lastStreamType = "chunk";
      if (isActive()) requestStreamRender();
      break;
    }
    case "thinking_chunk": {
      s.thinkingText += e.content || "";
      s.isStreaming = true;
      if (isActive()) {
        // P2-6: beginStick MUST run inside isActive() — it measures
        // getActiveMsgEl() of the ACTIVE tab; outside the guard it
        // would gate this tab's mutation on another tab's container.
        const stickTh = beginStick();
        const container = ensureAssistantMessage();
        if (!s._thinkingEl) {
          s._thinkingEl = document.createElement("details");
          s._thinkingEl.className = "thinking-block";
          s._thinkingEl.open = false;
          s._thinkingEl.innerHTML =
            '<summary>\u{1F4AD} Thinking...</summary><div class="thinking-body"></div>';
          container.appendChild(s._thinkingEl);
          s._thinkingEl.classList.add("is-thinking");
        }
        const body = s._thinkingEl.querySelector(".thinking-body");
        if (body) body.textContent = s.thinkingText;
        // Update summary with char count
        const summary = s._thinkingEl.querySelector("summary");
        if (summary)
          summary.textContent =
            "\u{1F4AD} Thinking... (" +
            Math.round(s.thinkingText.length / 4) +
            "tok)";
        endStick(stickTh);
      }
      break;
    }
    case "tool_use":
      if (isActive()) flushStreamSegment();
      s.toolCount++;
      s.currentText = "";
      // I1: the reset must invalidate the settle cache too. In a
      // BACKGROUND tab flushStreamSegment() is skipped (no full render,
      // no cache clear), so a surviving cache would keep settledIdx
      // pointing into the pre-tool text and the post-switch catch-up
      // render would drop the new turn's head into limbo.
      s._streamCache = null;
      // Detect new loop: if last event was tool_result (or first tool), it's a new loop
      if (s.lastStreamType !== "tool_use") {
        s.loopNum++;
        s.loopToolCount = 0;
        if (isActive()) {
          const container = ensureAssistantMessage();
          const hdr = document.createElement("div");
          hdr.className = "loop-header";
          hdr.textContent = "\u{1F504} loop " + s.loopNum;
          container.appendChild(hdr);
        }
      }
      s.loopToolCount++;
      s.lastStreamType = "tool_use";
      if (isActive()) addToolCall(e.tool_name, e.input, e.tool_use_id);
      break;
    case "tool_result": {
      s.lastStreamType = "tool_result";
      if (isActive()) addToolResult(e.tool_use_id, e.output, e.is_error);
      // A result that arrives while this tab is in the background cannot be
      // rendered by `addToolResult` (it is active-tab-only), but the entry has to
      // go either way — and the card must stop claiming the call is still running.
      // The verdict is the result's own, not "unrendered": a successful call
      // painted with a red cross reads as a failure the operator has to explain.
      else {
        const body = s.pendingTools
          .get(e.tool_use_id)
          ?.el?.querySelector(".tool-body");
        if (body) {
          body.className =
            "tool-body " + (e.is_error ? "tool-result-err" : "tool-result-ok");
          body.textContent =
            (e.is_error ? "\u2717" : "\u2713") +
            " Result not shown \u2014 this tab was in the background";
        }
        s.pendingTools.delete(e.tool_use_id);
      }
      const outStr =
        typeof e.output === "string"
          ? e.output
          : JSON.stringify(e.output || "");
      if (
        outStr.includes("@@") ||
        outStr.startsWith("diff --git") ||
        outStr.includes("--- a/") ||
        outStr.includes("+++ b/")
      ) {
        if (isActive())
          showDiffPreview("📄 Tool Diff: " + (e.tool_name || "Git"), outStr);
      }
      break;
    }
    case "permission_request":
      if (isActive())
        addPermissionRequest(
          e.tool_name,
          e.input,
          e.tool_use_id,
          e.target_path,
        );
      break;
    case "result":
      if (e.total_cost_usd !== undefined) s.totalCost = e.total_cost_usd;
      if (isActive()) {
        // Guarantee: pending frame flushed, full final render exactly once.
        flushStreamSegment();
        addStatsBar(e);
        updateSessionInfo(tab, cwd);
        if (tab.ws?.readyState === 1)
          tab.ws.send(
            JSON.stringify({ action: "rpc", method: "session.tokens" }),
          );
      }
      // A turn that finished should have no pending call left; if it does, the
      // result never arrived and its card must not keep saying "Running…".
      resetTurnState(s, "No result reported");
      capTranscriptFor(tab);
      if (isActive()) setBusy(false);
      break;
    case "error":
      // Retired before the error row is appended: that append trims, and a card
      // whose call errored out must not keep reading "Running…".
      retirePendingTools(s, "Errored");
      if (isActive()) flushStreamSegment();
      if (isActive()) {
        ensureAssistantMessage().innerHTML +=
          '<div style="color:var(--red)">\u2717 [' +
          esc(String(e.code || "Error")) +
          "] " +
          esc(e.message || "") +
          "</div>";
      }
      // The scheduler is global: only the active tab's frame may cancel its rAF.
      if (isActive()) cancelStreamRender();
      resetTurnState(s);
      if (isActive()) setBusy(false);
      break;
    case "state_update": {
      const p = e.patch || e;
      if (p.total_cost_usd !== undefined) s.totalCost = p.total_cost_usd;
      if (isActive()) updateSessionInfo(tab, cwd);
      break;
    }
    case "model_fallback":
      if (isActive())
        ensureAssistantMessage().innerHTML +=
          '<div style="color:var(--yellow)">\u26A0 ' +
          esc(e.from_model) +
          " \u2192 " +
          esc(e.to_model) +
          "</div>";
      break;
  }
}

function handleTabTalkTail(msg, tab, cwd, s, isActive, purpose) {
  const ms = msg.data.messages || [];
  if (!ms.length) return;
  const action = historyTailAction(
    purpose,
    getActiveMsgEl().querySelectorAll(".msg").length === 0,
  );
  if (action === "drop") return;
  if (action === "replay") {
    // The earlier messages are back in this window: the note cannot stay above them.
    getActiveMsgEl().querySelector(".transcript-trimmed")?.remove();
    let loopNum = 0;
    for (const m of ms) {
      const txt = (m.text || "").trim();
      const tools = m.tools || [];
      if (m.role === "user") {
        // Skip tool-result-only messages (they are part of the loop, not user input)
        if (!txt) continue;
        loopNum = 0;
        addUserMessage(txt);
      } else if (m.role === "assistant") {
        s.currentAssistantEl = null;
        s._currentTextEl = null;
        const hasTools = tools.length > 0;
        // If this assistant message has tools, it is a loop iteration
        if (hasTools) {
          loopNum++;
          // Add loop header
          const container = ensureAssistantMessage();
          const hdr = document.createElement("div");
          hdr.style.cssText =
            "font-size:11px;color:var(--text-dim);margin:4px 0;";
          hdr.textContent =
            "\u{1F504} loop " +
            loopNum +
            " (" +
            tools.length +
            " tool" +
            (tools.length > 1 ? "s" : "") +
            ")";
          container.appendChild(hdr);
          for (const t of tools) {
            const tn = toolLabel(t);
            const detail = typeof t === "object" && t.detail ? t.detail : "";
            const d = document.createElement("details");
            d.className = "tool-call";
            const label =
              tn === "Bash" && detail
                ? "$ " + esc(detail)
                : [
                      "FileRead",
                      "Read",
                      "FileWrite",
                      "Write",
                      "FileEdit",
                      "Edit",
                    ].includes(tn) && detail
                  ? esc(tn) + " " + esc(detail)
                  : esc(tn) + (detail ? " " + esc(detail) : "");
            d.innerHTML =
              "<summary>\u26A1 " +
              label +
              '</summary><div class="tool-body" style="color:var(--text-dim)">' +
              (detail ? esc(detail) : "(no detail)") +
              "</div>";
            container.appendChild(d);
          }
        }
        if (txt) {
          s.currentText = txt;
          ensureTextSegment();
          renderAssistantText();
          s.currentText = "";
        }
        s.currentAssistantEl = null;
        s._currentTextEl = null;
      }
    }
    return;
  }
  let h =
    '<div style="font-size:13px">\u{1F4DC} <b>History</b> (' +
    msg.data.count +
    "/" +
    msg.data.total +
    ')</div><div style="margin-top:8px;border-left:2px solid var(--border);padding-left:10px">';
  for (const m of ms) {
    const ts = esc(m.timestamp ? m.timestamp.slice(11, 19) : "");
    const txt = (m.text || "").trim();
    if (m.role === "user")
      h +=
        '<div style="margin:6px 0"><span style="color:var(--text-dim);font-size:11px">' +
        ts +
        '</span> <b style="color:var(--text-bright)">You</b><div style="margin-top:2px;color:var(--text)">' +
        (txt
          ? esc(txt.slice(0, 200)) + (txt.length > 200 ? "\u2026" : "")
          : "(attachment)") +
        "</div></div>";
    else if (m.role === "assistant")
      h +=
        '<div style="margin:6px 0"><span style="color:var(--text-dim);font-size:11px">' +
        ts +
        '</span> <b style="color:var(--accent)">BC</b>' +
        (m.tools && m.tools.length
          ? ' <span style="color:var(--cyan);font-size:11px">\u26A1' +
            m.tools.length +
            "</span>"
          : "") +
        '<div style="margin-top:2px;color:var(--text-dim)">' +
        (txt
          ? esc(txt.slice(0, 200)) + (txt.length > 200 ? "\u2026" : "")
          : m.tools && m.tools.length
            ? esc(m.tools.map(toolLabel).join(", "))
            : "...") +
        "</div></div>";
  }
  h += "</div>";
  addSystemMessage(h);
}

function handleTabSearchHistory(msg) {
  const sr = msg.data.results || [];
  if (!sr.length) return;
  // Append backend results to search overlay
  const existing = searchResults.innerHTML;
  let bh =
    '<div style="padding:8px 0;font-size:11px;color:var(--text-dim);border-top:1px solid var(--border);margin-top:8px">Session history matches (' +
    sr.length +
    ")</div>";
  for (const r of sr) {
    const ts = r.timestamp ? r.timestamp.slice(11, 19) : "";
    const role = r.role === "user" ? "You" : "BC";
    bh +=
      '<div class="search-hit"><div class="hit-role">' +
      esc(ts) +
      " " +
      esc(role) +
      '</div><div class="hit-text">' +
      esc(r.snippet || r.text || "").replace(
        new RegExp(escapeRegExp(esc(msg.data.query || "")), "gi"),
        (m) => "<mark>" + m + "</mark>",
      ) +
      "</div></div>";
  }
  searchResults.innerHTML = existing + bh;
  searchOverlay.classList.remove("hidden");
}

function handleTabRpcResult(tab, msg, cwd, s, isActive) {
  if (msg.method === "session.tokens" && isActive()) {
    s.contextTokens = msg.data.current_tokens || 0;
    updateSessionInfo(tab, cwd);
  } else if (msg.method === "projectsList" && isActive()) {
    renderProjects(msg.data.projects || []);
  } else if (msg.method === "talkTail") {
    // #662: the tag is consumed on every reply — including one dropped because
    // this tab is inactive — so a stale tag can never silence a later /history.
    const purpose = s.autoTailPending ? "auto" : "explicit";
    s.autoTailPending = false;
    if (isActive()) handleTabTalkTail(msg, tab, cwd, s, isActive, purpose);
  } else if (msg.method === "searchHistory" && isActive()) {
    handleTabSearchHistory(msg);
  }
}

// Shared message handler for all tabs (used by connectTab and init)
function handleTabMessage(tab, msg) {
  const cwd = tab.cwd,
    s = tab.state;
  const isActive = () => activeTab === cwd;
  switch (msg.type) {
    case "init":
      handleTabInitMessage(tab, msg, cwd, s, isActive);
      break;
    case "stream":
      if (msg.data?.type) {
        handleTabStreamEvent(tab, msg.data, cwd, s, isActive);
      }
      break;
    case "compactDone":
      if (isActive()) {
        const r = msg.data;
        addSystemMessage(
          "\u{1F5DC}\uFE0F Compacted: " +
            r.tokens_before.toLocaleString() +
            " \u2192 " +
            r.tokens_after.toLocaleString() +
            " tokens",
        );
      }
      break;
    case "rpcResult":
      handleTabRpcResult(tab, msg, cwd, s, isActive);
      break;
    case "trustCard":
      if (isActive()) addTrustCard(msg.data);
      break;
    case "trustGranted":
      if (isActive()) handleTrustGranted(msg.data);
      break;
    case "trustDenied":
      if (isActive()) showTrustDenied(msg.data);
      break;
    case "trustError":
      if (isActive()) showTrustError(msg.data);
      break;
    case "error":
      if (isActive()) setStatus(msg.message, "error");
      break;
    case "submitRejected": {
      // The gateway names a submit the daemon refused (`session busy`, -32001: one
      // submitter per session, so a message from another tab). This frame is the
      // only evidence — no stream event follows, and "no frame has arrived yet"
      // is indistinguishable from a slow model — so the rejection is a frame of its
      // own rather than a guess from three state fields. It arrives on the socket
      // that submitted, so exactly this tab gives its turn back.
      //
      // The state resets are per-tab and run either way; everything under them
      // touches GLOBAL DOM — the composer, the appended row, the status line — and
      // a refusal arriving while another tab is on screen would otherwise hide that
      // tab's abort button, unmute its live region and write this tab's failure
      // into its transcript.
      s.queryStartTime = 0;
      s.currentText = "";
      s._streamCache = null;
      if (isActive()) {
        setBusy(false);
        // Two surfaces for two audiences: the row is where a sighted operator is
        // looking (the sidebar is a closed drawer on a phone), the status line is
        // the live region a screen reader announces — the transcript is muted.
        addSystemMessage(
          "\u26A0 Not sent \u2014 " + esc(msg.message || "refused"),
        );
        setStatus(msg.message || "Submit refused", "error");
      } else {
        s.submitNotice = msg.message || "Submit refused";
      }
      break;
    }
    case "submitDone":
      // A resolved submit can still be a failed turn: the daemon answers
      // `{status:"error"}` when the turn's stream closed without a terminal event,
      // and no `result`/`error` frame follows. Nothing else would ever settle it.
      // Any resolved submit while this tab still believes a turn is running means
      // the terminal frame is not coming (a tab has one submit in flight), so the
      // turn is over either way; the status only chooses the wording.
      if (s.queryStartTime > 0) {
        const failed = msg.data?.status === "error";
        const notice = failed
          ? "The turn ended without a result"
          : "The turn finished without a result frame";
        resetTurnState(s, notice);
        if (isActive()) {
          setBusy(false);
          addSystemMessage("\u26A0 " + notice);
          setStatus(notice, "error");
        } else {
          s.submitNotice = notice;
        }
      }
      break;
  }
}

// ═══════════════════════════════════════════════════════════════
// Management Panels
// ═══════════════════════════════════════════════════════════════
const panelOverlay = $("panel-overlay"),
  panelTitle = $("panel-title"),
  panelBody = $("panel-body");
$("panel-close").onclick = () => panelOverlay.classList.add("hidden");
panelOverlay.addEventListener("click", (e) => {
  if (e.target === panelOverlay) panelOverlay.classList.add("hidden");
});
panelBody.addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-action]");
  if (!btn) return;
  const action = btn.dataset.action;
  const id = btn.dataset.id;
  if (action === "mcp-refresh") {
    panelMcpRefresh(parseInt(id, 10));
  } else if (action === "task-stop") {
    panelTaskStop(id);
  }
});

function openPanel(title, contentHtml) {
  panelTitle.textContent = title;
  panelBody.innerHTML = contentHtml;
  panelOverlay.classList.remove("hidden");
}
function panelRpc(method, params) {
  const w = getActiveWs();
  // params===undefined gönderilirse unit-variant RPC'ler (config.model gibi)
  // daemon tarafında doğru deserialize edilir; boş {} zorlamak hataya yol açar.
  const payload = { action: "rpc", method };
  if (params !== undefined) payload.params = params;
  if (w?.readyState === 1) w.send(JSON.stringify(payload));
}
function panelError(msg) {
  return '<div class="panel-error">❌ ' + esc(msg) + "</div>";
}

// Visible feedback for rejected RPCs. The error text is untrusted (echoed
// from the daemon / client), so both the banner and the in-panel notice are
// built with textContent only — never innerHTML.
function showRpcError(message) {
  let banner = document.getElementById("rpc-error-banner");
  if (!banner) {
    banner = document.createElement("div");
    banner.id = "rpc-error-banner";
    banner.setAttribute("role", "alert");
    Object.assign(banner.style, {
      position: "fixed",
      top: "12px",
      left: "50%",
      transform: "translateX(-50%)",
      zIndex: "1000",
      maxWidth: "90vw",
      padding: "10px 16px",
      border: "1px solid var(--red)",
      borderRadius: "8px",
      background: "var(--bg-secondary)",
      color: "var(--red)",
      fontSize: "13px",
      boxShadow: "0 4px 16px rgba(0,0,0,0.5)",
      cursor: "pointer",
    });
    banner.addEventListener("click", () => banner.remove());
    document.body.appendChild(banner);
  }
  banner.textContent = "Action failed: " + message;
  // Replace the transient "Adding..."/"Deleting..." placeholder in an open
  // panel so the operator is not left staring at a spinner that never ends.
  if (panelOverlay && !panelOverlay.classList.contains("hidden") && panelBody) {
    panelBody.textContent = "";
    const notice = document.createElement("div");
    notice.className = "panel-error";
    notice.textContent = message;
    panelBody.appendChild(notice);
  }
}

// ── 7.1 Model Management Panel ──
$("btn-model").onclick = () => {
  const s = getActiveState();
  const model = s._currentModel || "(unknown)";
  openPanel(
    "🤖 Model Management",
    '<div style="margin-bottom:12px"><b>Current Model:</b> <span style="color:var(--accent)">' +
      esc(model) +
      "</span></div>" +
      '<div id="panel-model-info" class="panel-empty">Loading model config…</div>' +
      '<div style="margin:12px 0 8px"><label>Switch to:</label></div>' +
      '<select id="panel-model-select" style="width:100%"></select>' +
      '<div id="panel-model-custom-row" style="margin-top:6px;display:none">' +
      '<input id="panel-model-input" placeholder="custom model name" style="width:100%"></div>' +
      '<button id="panel-model-switch" style="margin-top:8px">Switch Model</button>' +
      '<div id="panel-model-result"></div>',
  );
  $("panel-model-switch").onclick = () => {
    const sel = $("panel-model-select");
    let v;
    if (sel.value === "__custom__") v = $("panel-model-input").value.trim();
    else v = sel.value;
    if (!v) return;
    panelRpc("switchModel", { model: v });
    $("panel-model-result").innerHTML =
      '<div style="color:var(--text-dim)">Switching...</div>';
  };
  // Fetch full config (primary + fallback chain) via config.model RPC
  panelRpc("config.model");
};

window.panelRenderModelConfig = function (data) {
  const info = $("panel-model-info");
  if (!info) return;
  const sel = $("panel-model-select");
  if (!sel) return;
  if (data.error) {
    info.innerHTML = panelError(data.error);
    return;
  }
  const rows = [];
  if (data.primary_model) {
    rows.push(
      "<div>📦 <b>" +
        esc(data.primary_model) +
        '</b> <span style="color:var(--text-dim)">(' +
        esc(data.primary_api_type || "?") +
        ")</span></div>",
    );
    if (data.primary_context_window)
      rows.push(
        '<div style="color:var(--text-dim);font-size:12px">Context: ' +
          fmtTok(data.primary_context_window) +
          " · compact @ " +
          Math.round((data.primary_threshold_ratio || 0.7) * 100) +
          "%</div>",
      );
    if (data.primary_base_url)
      rows.push(
        '<div style="color:var(--text-dim);font-size:12px">' +
          esc(data.primary_base_url) +
          "</div>",
      );
    if (data.primary_api_key_masked)
      rows.push(
        '<div style="color:var(--text-dim);font-size:12px">Key: ' +
          esc(data.primary_api_key_masked) +
          "</div>",
      );
  }
  info.innerHTML = rows.join("");
  // Populate selector: primary + fallbacks + custom
  const opts = [];
  if (data.primary_model)
    opts.push({
      v: data.primary_model,
      l: "★ " + data.primary_model + " (primary)",
    });
  for (const f of data.fallback_chain || []) {
    if (
      f.model &&
      f.model !== data.primary_model &&
      !opts.some((o) => o.v === f.model)
    )
      opts.push({
        v: f.model,
        l: f.model + (f.api_type ? " (" + f.api_type + ")" : ""),
      });
  }
  opts.push({ v: "__custom__", l: "✏️ Custom model…" });
  sel.innerHTML = opts
    .map((o) => '<option value="' + esc(o.v) + '">' + esc(o.l) + "</option>")
    .join("");
  if (s_activeModelMatches(sel, data)) sel.value = data.primary_model;
  sel.onchange = () => {
    $("panel-model-custom-row").style.display =
      sel.value === "__custom__" ? "block" : "none";
  };
};
function s_activeModelMatches(sel, data) {
  const s = getActiveState();
  return (
    s._currentModel &&
    s._currentModel !== data.primary_model &&
    sel.querySelector('option[value="' + CSS.escape(s._currentModel) + '"]')
  );
}

// ── 7.4 Memory Management Panel ──
// List view only: memory mutations stay behind the operator-typed
// slash-command bridge (/memory add|delete), never a page-reachable RPC.
$("btn-memory").onclick = () => {
  openPanel(
    "🧠 Memory Management",
    '<div class="panel-empty">Loading...</div>',
  );
  panelRpc("memoryList");
};

function renderMemoryPanel(memories) {
  const items = (memories || [])
    .map(
      (m) =>
        '<div class="panel-item"><div class="panel-item-text"><div>' +
        esc(m.content || m.text || "") +
        '</div><div class="panel-item-id">' +
        esc(m.id || "") +
        (m.category ? " · " + esc(m.category) : "") +
        "</div></div></div>",
    )
    .join("");
  panelBody.innerHTML = items || '<div class="panel-empty">No memories</div>';
}

// ── 7.5 Cron Management Panel ──
// List view only: cron mutations stay behind the operator-typed
// slash-command bridge (/cron add|remove|toggle).
$("btn-cron").onclick = () => {
  openPanel("⏰ Cron Jobs", '<div class="panel-empty">Loading...</div>');
  panelRpc("cronList");
};

function renderCronPanel(jobs) {
  const items = (jobs || [])
    .map(
      (j) =>
        '<div class="panel-item"><div class="panel-item-text"><div>' +
        esc(j.name || j.id || "") +
        '</div><div class="panel-item-id">' +
        esc(j.schedule || "") +
        " · " +
        (j.enabled
          ? '<span style="color:var(--green)">enabled</span>'
          : '<span style="color:var(--red)">disabled</span>') +
        '</div><div class="panel-item-id" style="margin-top:2px">' +
        esc((j.prompt || "").slice(0, 60)) +
        "</div></div></div>",
    )
    .join("");
  panelBody.innerHTML = items || '<div class="panel-empty">No cron jobs</div>';
}

// ── 7.6 MCP Servers Panel ──
// Plain script: cannot import ts-ipc/mcp.ts — the state→color grouping
// must stay field-compatible with mcp.ts's statusGlyph semantics.
let mcpRelistTimer = null;
// Rows currently rendered; row buttons pass the index (server names can
// contain quotes that esc() does not JS-escape for inline handlers).
let mcpPanelServers = [];

$("btn-mcp").onclick = () => {
  clearTimeout(mcpRelistTimer);
  mcpRelistTimer = null;
  openPanel(
    "🔌 MCP Servers",
    '<div id="panel-mcp-info" class="panel-empty">Loading...</div>' +
      '<div style="margin-top:12px;border-top:1px solid var(--border);padding-top:12px">' +
      '<button id="panel-mcp-refresh-all">Refresh All</button>' +
      '<span id="panel-mcp-status" style="margin-left:8px;color:var(--text-dim)"></span></div>',
  );
  $("panel-mcp-refresh-all").onclick = () => requestMcpRefresh(null);
  panelRpc("listMcpServers"); // no params: unit-variant RPC (see panelRpc)
};

function mcpStateColor(state) {
  if (state === "ready") return "var(--green)";
  if (state === "connecting") return "var(--accent)";
  if (state === "failed" || state === "disconnected") return "var(--red)";
  return "var(--text-dim)"; // skipped / requires_restart / disabled_by_config
}

function renderMcpPanel(data) {
  const el = $("panel-mcp-info");
  if (!el) return; // panel closed or content replaced mid-settle
  const st = $("panel-mcp-status");
  if (st) st.textContent = "";
  if (data.error) {
    el.innerHTML = panelError(data.error);
    return;
  }
  mcpPanelServers = data.servers || [];
  const rows = mcpPanelServers
    .map((s, i) => {
      const rt = s.runtime || {};
      const state = rt.state || null;
      const color = state
        ? mcpStateColor(state)
        : s.disabled
          ? "var(--text-dim)"
          : "var(--green)";
      const cmd = s.command
        ? (s.command + " " + (s.args || []).join(" ")).trim()
        : "";
      const target = cmd || s.url || "";
      const meta = [];
      if (state) meta.push(state);
      if (rt.tool_count) meta.push(rt.tool_count + " tools");
      if (rt.restarts) meta.push(rt.restarts + " restarts");
      if (rt.reason) meta.push(rt.reason);
      let h =
        '<div class="panel-item"><div class="panel-item-text"><div>' +
        '<span style="color:' +
        color +
        '">●</span> <b>' +
        esc(s.name) +
        "</b>" +
        ' <span style="color:var(--text-dim)">[' +
        esc(s.server_type) +
        "] [" +
        esc(s.source) +
        "]</span></div>";
      if (target)
        h +=
          '<div class="panel-item-id">' +
          esc(target.length > 60 ? target.slice(0, 60) + "…" : target) +
          "</div>";
      if (meta.length)
        h += '<div class="panel-item-id">' + esc(meta.join(" — ")) + "</div>";
      h +=
        '</div><div class="panel-item-actions"><button class="btn-secondary" data-action="mcp-refresh" data-id="' +
        i +
        '">Refresh</button></div></div>';
      return h;
    })
    .join("");
  el.innerHTML =
    rows || '<div class="panel-empty">No MCP servers configured</div>';
}

// mcpRefresh replies with the PRE-refresh snapshot; re-list once states settle.
function requestMcpRefresh(name) {
  panelRpc("mcpRefresh", { server: name });
  const st = $("panel-mcp-status");
  if (st)
    st.textContent = name
      ? "Refreshing " + name + "…"
      : "Refreshing all servers…";
  clearTimeout(mcpRelistTimer);
  mcpRelistTimer = setTimeout(() => {
    mcpRelistTimer = null;
    if (panelOverlay.classList.contains("hidden")) return;
    if (!$("panel-mcp-info")) return; // another panel replaced the content
    panelRpc("listMcpServers");
  }, 2000);
}
window.panelMcpRefresh = function (i) {
  const s = mcpPanelServers[i];
  if (s) requestMcpRefresh(s.name);
};

// ── 7.7 Background Tasks Panel ──
// List view only: task creation stays behind the operator-typed
// slash-command bridge (/task).
$("btn-tasks").onclick = () => {
  openPanel("📋 Background Tasks", '<div class="panel-empty">Loading...</div>');
  panelRpc("taskList");
};

function renderTasksPanel(tasks) {
  const items = (tasks || [])
    .map(
      (t) =>
        '<div class="panel-item"><div class="panel-item-text"><div>' +
        esc(t.description || t.id || "") +
        '</div><div class="panel-item-id">' +
        esc(t.id || "") +
        ' · <span style="color:' +
        (t.status === "running"
          ? "var(--green)"
          : t.status === "failed"
            ? "var(--red)"
            : "var(--text-dim)") +
        '">' +
        esc(t.status || "unknown") +
        "</span></div></div>" +
        '<div class="panel-item-actions">' +
        (t.status === "running"
          ? '<button class="btn-danger" data-action="task-stop" data-id="' +
            esc(t.id) +
            '">Stop</button>'
          : "") +
        "</div></div>",
    )
    .join("");
  panelBody.innerHTML =
    items || '<div class="panel-empty">No background tasks</div>';
}
window.panelTaskStop = function (id) {
  // Daemon schema is TaskStopParams {task_id} (#468 param validation
  // surfaced the old `{id}` shape, which the daemon always rejected).
  panelRpc("taskStop", { task_id: id });
  panelBody.innerHTML = '<div class="panel-empty">Stopping...</div>';
};

// ── 7.9 Conversation History Panel ──
$("btn-history").onclick = () => {
  openPanel(
    "📜 Conversation History",
    '<div class="panel-empty">Loading...</div>' +
      '<div style="margin-top:12px"><label>Count:</label> <input id="panel-hist-count" type="number" value="50" style="width:60px;display:inline-block"> <button id="panel-hist-load">Load</button></div>',
  );
  panelRpc("talkTail", { count: 50 });
  const loadBtn = $("panel-hist-load");
  if (loadBtn)
    loadBtn.onclick = () => {
      const c = parseInt($("panel-hist-count").value) || 50;
      panelRpc("talkTail", { count: c });
      panelBody.innerHTML = '<div class="panel-empty">Loading...</div>';
    };
};

function renderHealthPanel(data) {
  const el = $("panel-health-info");
  if (!el) return;
  if (data.error) {
    el.innerHTML = panelError(data.error);
    return;
  }
  const sum = data.summary || {},
    th = data.thresholds || {},
    tools = data.tools || [];
  const verbose = panelBody.dataset.healthAll === "1";
  const html = [];
  if (!sum.tracked) {
    html.push('<div class="panel-empty">No tool calls recorded yet.</div>');
  } else if (!sum.degraded && !sum.disabled) {
    html.push(
      "<div>✅ All <b>" +
        sum.tracked +
        "</b> tracked tool" +
        (sum.tracked === 1 ? "" : "s") +
        " healthy (" +
        sum.total_calls +
        " call" +
        (sum.total_calls === 1 ? "" : "s") +
        ")</div>",
    );
  } else {
    for (const t of tools) {
      if (t.status === "Healthy") continue;
      const icon = t.status === "Disabled" ? "🚫" : "⚠️";
      const rate = t.total_calls
        ? Math.round((t.failure_count / t.total_calls) * 100) + "%"
        : "0%";
      html.push(
        "<div style='margin:6px 0 2px'>" +
          icon +
          " <b>" +
          esc(t.tool_name) +
          "</b> — " +
          esc(t.status) +
          " · " +
          t.consecutive_failures +
          " consecutive failures · " +
          rate +
          " failure rate</div>",
      );
      const last = (t.recent_failures || []).slice(-1)[0];
      if (last)
        html.push(
          '<div style="font-size:11px;color:var(--text-dim);margin-left:18px;word-break:break-all">' +
            esc(String(last).slice(0, 120)) +
            "</div>",
        );
    }
    html.push(
      '<div style="margin-top:8px">✅ ' +
        (sum.healthy || 0) +
        "/" +
        sum.tracked +
        " healthy · " +
        sum.total_calls +
        " calls total</div>",
    );
  }
  if (verbose) {
    html.push(
      '<div style="margin-top:8px;color:var(--text-dim);font-size:11px">thresholds: degrade ' +
        th.degrade +
        " / disable " +
        th.disable +
        " / recover " +
        th.recovery_minutes +
        "m</div>",
    );
    for (const t of tools) {
      if (t.status !== "Healthy") continue;
      html.push(
        '<div style="font-size:12px">• ' +
          esc(t.tool_name) +
          " — " +
          t.total_calls +
          " calls · " +
          t.failure_count +
          " failures</div>",
      );
    }
  }
  el.innerHTML = html.join("");
}

// ═══════════════════════════════════════════════════════════════
// Panel RPC Result Handler (extend handleTabMessage)
// ═══════════════════════════════════════════════════════════════
const _origHandleTabMessage = handleTabMessage;
handleTabMessage = function (tab, msg) {
  // Intercept rpcResult for panel updates when panel is open
  if (msg.type === "rpcResult" && !panelOverlay.classList.contains("hidden")) {
    const method = msg.method,
      data = msg.data || {};
    if (method === "switchModel") {
      const el = $("panel-model-result");
      if (el) {
        if (data.error) el.innerHTML = panelError(data.error);
        else {
          el.innerHTML =
            '<div style="color:var(--green)">✓ Switched to: ' +
            esc(data.model || data.active_model || "done") +
            "</div>";
          const s = getActiveState();
          s._currentModel = data.model || data.active_model || "";
        }
      }
    } else if (method === "config.model") {
      window.panelRenderModelConfig(data);
    } else if (method === "memoryList") {
      renderMemoryPanel(data.memories || data.items || []);
    } else if (method === "cronList") {
      renderCronPanel(data.jobs || data.items || []);
    } else if (method === "toolHealth") {
      renderHealthPanel(data);
    } else if (method === "taskList") {
      renderTasksPanel(data.tasks || data.items || []);
    } else if (method === "taskStop") {
      panelRpc("taskList");
    } else if (method === "listMcpServers") {
      renderMcpPanel(data);
    } else if (method === "mcpRefresh") {
      // The relist timer was scheduled at request time; surface the result.
      const st = $("panel-mcp-status");
      if (st) {
        if (data.error) st.innerHTML = panelError(data.error);
        else
          st.textContent = "Refresh requested — waiting for states to settle…";
      }
    } else if (
      method === "talkTail" &&
      panelTitle.textContent.includes("History")
    ) {
      const ms = data.messages || [];
      let h =
        '<div style="margin-bottom:8px;color:var(--text-dim)">Showing ' +
        (data.count || ms.length) +
        " of " +
        (data.total || "?") +
        " messages</div>";
      if (!ms.length)
        h += '<div class="panel-empty">No conversation history</div>';
      for (const m of ms) {
        const ts = m.timestamp
          ? m.timestamp.slice(0, 19).replace("T", " ")
          : "";
        const role = m.role === "user" ? "You" : "Kervan";
        const roleColor =
          m.role === "user" ? "var(--text-bright)" : "var(--accent)";
        const txt = (m.text || "").trim();
        h +=
          '<div class="panel-item" style="flex-direction:column;align-items:flex-start"><div style="font-size:11px;color:var(--text-dim)">' +
          esc(ts) +
          ' <b style="color:' +
          roleColor +
          '">' +
          role +
          "</b>" +
          (m.tools && m.tools.length ? " ⚡" + m.tools.length : "") +
          '</div><div style="margin-top:2px">' +
          esc(txt.slice(0, 150)) +
          (txt.length > 150 ? "…" : "") +
          "</div></div>";
      }
      h +=
        '<div style="margin-top:12px"><label>Count:</label> <input id="panel-hist-count" type="number" value="' +
        (data.count || 50) +
        '" style="width:60px;display:inline-block"> <button id="panel-hist-load">Load</button></div>';
      panelBody.innerHTML = h;
      const loadBtn = $("panel-hist-load");
      if (loadBtn)
        loadBtn.onclick = () => {
          const c = parseInt($("panel-hist-count").value) || 50;
          panelRpc("talkTail", { count: c });
          panelBody.innerHTML = '<div class="panel-empty">Loading...</div>';
        };
    }
  }
  // Handle generic RPC errors for panels
  if (
    msg.type === "rpcResult" &&
    msg.data?.error &&
    !panelOverlay.classList.contains("hidden")
  ) {
    const existing = panelBody.querySelector(".panel-error");
    if (!existing) panelBody.innerHTML += panelError(msg.data.error);
  }
  // Skip original handler for talkTail when history panel is open (avoid double-render)
  if (
    msg.type === "rpcResult" &&
    msg.method === "talkTail" &&
    !panelOverlay.classList.contains("hidden") &&
    panelTitle.textContent.includes("History")
  ) {
    return;
  }
  // Call original handler for normal message processing
  _origHandleTabMessage(tab, msg);
};

// Track current model from init and state updates
(function () {
  const _h = handleTabMessage;
  handleTabMessage = function (tab, msg) {
    if (msg.type === "init" && msg.data) {
      if (msg.data.model) tab.state._currentModel = msg.data.model;
      if (msg.data.active_model)
        tab.state._currentModel = msg.data.active_model;
    }
    if (msg.type === "stream" && msg.data?.type === "state_update") {
      const p = msg.data.patch || msg.data;
      if (p.model) tab.state._currentModel = p.model;
      if (p.active_model) tab.state._currentModel = p.active_model;
    }
    _h(tab, msg);
  };
})();

// ═══════════════════════════════════════════════════════════════
// 8. Graph & DAG Visualizer Controller
// ═══════════════════════════════════════════════════════════════
(function initGraphVisualizer() {
  const graphPanel = $("graph-panel");
  if (!graphPanel) return;

  const btnGraph = $("btn-graph"),
    btnCloseGraph = $("btn-close-graph"),
    btnGraphSplit = $("btn-graph-split"),
    btnExportSvg = $("btn-graph-export-svg"),
    btnCopyMermaid = $("btn-graph-copy-mermaid"),
    btnModeCausal = $("btn-graph-mode-causal"),
    btnModeTeam = $("btn-graph-mode-team"),
    causalControls = $("graph-causal-controls"),
    teamControls = $("graph-team-controls"),
    urnInput = $("graph-urn-input"),
    btnFetch = $("btn-graph-fetch"),
    btnTeamFetch = $("btn-graph-team-fetch"),
    teamStatusBadge = $("graph-team-status-badge"),
    timeTravelBar = $("graph-time-travel-bar"),
    btnScrubPrev = $("btn-scrub-prev"),
    btnScrubNext = $("btn-scrub-next"),
    btnScrubLive = $("btn-scrub-live"),
    scrubSlider = $("graph-scrub-slider"),
    seqBadge = $("graph-seq-badge"),
    timestampBadge = $("graph-timestamp-badge"),
    canvasViewport = $("graph-canvas-viewport"),
    canvasContainer = $("graph-canvas-container"),
    mermaidOutput = $("graph-mermaid-output"),
    emptyState = $("graph-empty-state"),
    btnZoomIn = $("btn-zoom-in"),
    btnZoomOut = $("btn-zoom-out"),
    btnZoomReset = $("btn-zoom-reset"),
    inspectorDrawer = $("graph-inspector-drawer"),
    inspectorTitle = $("inspector-node-title"),
    inspectorBody = $("inspector-body"),
    btnCloseInspector = $("btn-close-inspector");

  const graphState = {
    mode: "causal", // "causal" | "team"
    urn: "",
    whyData: null,
    normalizedGraph: null,
    mermaidCode: "",
    historyEvents: [],
    minSeq: 1,
    maxSeq: 1,
    currentSeq: null, // null means live head
    teamDef: null,
    activeTeamStatuses: {},
    transform: { scale: 1, x: 0, y: 0 },
    isDragging: false,
    dragStart: { x: 0, y: 0 },
    isFullWidth: false,
    debounceTimer: null,
  };

  // ── Mermaid Syntax Helpers ──
  function escapeMermaidId(id) {
    if (!id) return "node";
    if (/[^\x00-\x7F]/.test(id)) {
      let hash = 0;
      for (let i = 0; i < id.length; i++) {
        hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
      }
      return "n_" + Math.abs(hash).toString(36);
    }
    let s = String(id).replace(/[^a-zA-Z0-9_]/g, "_");
    if (s.replace(/_/g, "").length === 0) {
      let hash = 0;
      for (let i = 0; i < id.length; i++) {
        hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
      }
      s = "n_" + Math.abs(hash).toString(36);
    } else if (/^[0-9]/.test(s)) {
      s = "n_" + s;
    }
    return s;
  }

  function escapeMermaidLabel(text) {
    if (!text) return "";
    return String(text)
      .replace(/"/g, "#quot;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/\r?\n/g, "<br/>")
      .trim();
  }

  function shortLabel(urnOrId) {
    if (!urnOrId) return "";
    if (urnOrId.startsWith("urn:")) {
      const parts = urnOrId.split(":");
      return parts[parts.length - 1] || urnOrId;
    }
    return urnOrId;
  }

  function normalizeWhyToGraph(why) {
    if (!why || typeof why !== "object") {
      return { nodes: [], edges: [] };
    }
    if (Array.isArray(why?.nodes) && Array.isArray(why?.edges)) {
      return { nodes: [...why.nodes], edges: [...why.edges] };
    }
    if (!why?.target_urn) {
      return { nodes: [], edges: [] };
    }
    const nodesMap = new Map();
    const edges = [];
    const targetUrn = why.target_urn;
    nodesMap.set(targetUrn, {
      id: targetUrn,
      label: shortLabel(targetUrn),
      kind: "Entity",
      is_stale: Boolean(why?.is_stale),
      is_root_cause: Boolean(
        why?.is_stale &&
        (!why?.chain || why.chain.length === 0) &&
        why?.root_cause,
      ),
      metadata: { urn: targetUrn, is_stale: why?.is_stale, notes: why?.notes },
    });

    const chain = why?.chain || [];
    let currentTarget = targetUrn;
    for (let i = 0; i < chain.length; i++) {
      const step = chain[i];
      const nodeId = step.node;
      const kind = nodeId.startsWith("urn:")
        ? "Entity"
        : nodeId.startsWith("act") || nodeId.startsWith("run")
          ? "Activity"
          : nodeId.startsWith("agent")
            ? "Agent"
            : "Activity";

      if (!nodesMap.has(nodeId)) {
        nodesMap.set(nodeId, {
          id: nodeId,
          label: shortLabel(nodeId),
          kind,
          is_stale: true,
          metadata: {
            seq: step.seq,
            relation: step.relation,
            description: step.description,
            causation_id: step.causation_id,
          },
        });
      }

      const rel = step.relation || "WasInvalidatedBy";
      let edgeKind = "WasInvalidatedBy";
      let edgeLabel = "invalidated by";
      if (/derived/i.test(rel)) {
        edgeKind = "WasDerivedFrom";
        edgeLabel = "derived from";
      } else if (/generated/i.test(rel)) {
        edgeKind = "WasGeneratedBy";
        edgeLabel = "generated by";
      } else if (/invalidated/i.test(rel)) {
        edgeKind = "WasInvalidatedBy";
        edgeLabel = step.seq
          ? "invalidated by (seq " + step.seq + ")"
          : "invalidated by";
      } else if (step.description) {
        edgeLabel = step.description;
      }

      edges.push({
        from: currentTarget,
        to: nodeId,
        kind: edgeKind,
        label: edgeLabel,
      });
      currentTarget = nodeId;
    }

    if (why?.root_cause && !nodesMap.has(why.root_cause)) {
      const rootId = why.root_cause;
      const kind = rootId.startsWith("urn:") ? "Entity" : "Activity";
      nodesMap.set(rootId, {
        id: rootId,
        label: shortLabel(rootId),
        kind,
        is_stale: true,
        is_root_cause: true,
        metadata: {
          root_cause: true,
          seq: why.root_seq,
          causation_id: why.root_causation_id,
        },
      });
      edges.push({
        from: currentTarget,
        to: rootId,
        kind: "WasInvalidatedBy",
        label: why.root_seq
          ? "root cause (seq " + why.root_seq + ")"
          : "root cause",
      });
    }

    return { nodes: Array.from(nodesMap.values()), edges };
  }

  function generateCausalMermaid(input) {
    const graph = normalizeWhyToGraph(input);
    if (graph.nodes.length === 0) {
      return 'graph TD\n  emptyNode["No graph data"]:::freshNode\n  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;';
    }
    const lines = ["graph TD", "  %% Node definitions"];

    for (const node of graph.nodes) {
      const id = escapeMermaidId(node.id);
      const label = escapeMermaidLabel(node.label || node.id);
      if (node.kind === "Entity") {
        const cls =
          node.is_stale || node.is_root_cause ? "staleNode" : "freshNode";
        lines.push("  " + id + '["📄 ' + label + '"]:::' + cls);
      } else if (node.kind === "Activity") {
        lines.push("  " + id + '{{"⚡ ' + label + '"}}:::activityNode');
      } else if (node.kind === "Agent") {
        lines.push("  " + id + '(["🤖 ' + label + '"]):::agentNode');
      } else {
        lines.push("  " + id + '["' + label + '"]:::freshNode');
      }
    }

    lines.push("  %% Edges");
    for (const edge of graph.edges) {
      const fromId = escapeMermaidId(edge.from);
      const toId = escapeMermaidId(edge.to);
      const rawKind = edge.kind || "";
      const rawLabel = edge.label ? escapeMermaidLabel(edge.label) : "";
      if (rawKind === "WasInvalidatedBy" || /invalidated/i.test(rawKind)) {
        const lbl = rawLabel || "invalidated by";
        lines.push("  " + fromId + " -.->|" + lbl + "| " + toId);
      } else if (rawKind === "WasDerivedFrom" || /derived/i.test(rawKind)) {
        const lbl = rawLabel || "derived from";
        lines.push("  " + fromId + " -->|" + lbl + "| " + toId);
      } else if (rawKind === "WasGeneratedBy" || /generated/i.test(rawKind)) {
        lines.push("  " + fromId + " ==>|" + lbl + "| " + toId);
      } else if (rawLabel) {
        lines.push("  " + fromId + " -->|" + rawLabel + "| " + toId);
      } else {
        lines.push("  " + fromId + " --> " + toId);
      }
    }

    lines.push(
      "  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
    );
    lines.push(
      "  classDef staleNode fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
    );
    lines.push(
      "  classDef activityNode fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
    );
    lines.push(
      "  classDef agentNode fill:#fef7e0,stroke:#f9ab00,stroke-width:2px,color:#b06000;",
    );

    return lines.join("\n");
  }

  function generateTeamMermaid(teamDef, activeStatuses) {
    if (
      !teamDef ||
      !Array.isArray(teamDef.agents) ||
      teamDef.agents.length === 0
    ) {
      return 'graph LR\n  emptyTeam["No active team"]:::status_pending\n  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;';
    }
    const lines = ["graph LR", "  %% Agent Nodes"];
    const agents = teamDef.agents;
    for (const agent of agents) {
      const status =
        (activeStatuses && activeStatuses[agent.id]) ||
        agent.status ||
        "pending";
      const agentId = escapeMermaidId(agent.id);
      const agentName = escapeMermaidLabel(agent.name || agent.id);
      lines.push(
        "  " +
          agentId +
          '["' +
          agentName +
          "<br/><i>" +
          status +
          '</i>"]:::status_' +
          status,
      );
    }
    lines.push("  %% Dependencies");
    for (const agent of agents) {
      const agentId = escapeMermaidId(agent.id);
      for (const dep of agent.dependencies || []) {
        const depId = escapeMermaidId(dep);
        lines.push("  " + depId + " --> " + agentId);
      }
    }

    lines.push(
      "  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;",
    );
    lines.push(
      "  classDef status_running fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
    );
    lines.push(
      "  classDef status_completed fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
    );
    lines.push(
      "  classDef status_failed fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
    );
    lines.push(
      "  classDef status_skipped fill:#fef7e0,stroke:#f9ab00,stroke-width:1px,color:#b06000;",
    );

    return lines.join("\n");
  }

  // ── Pan / Zoom Engine ──
  function updateCanvasTransform() {
    if (!canvasContainer) return;
    canvasContainer.style.transform =
      "translate(" +
      graphState.transform.x +
      "px, " +
      graphState.transform.y +
      "px) scale(" +
      graphState.transform.scale +
      ")";
  }

  function resetCanvasTransform() {
    graphState.transform = { scale: 1, x: 0, y: 0 };
    updateCanvasTransform();
  }

  // ── Render Mermaid Diagram ──
  async function renderGraphMermaid(mermaidCode) {
    if (!mermaidCode || !mermaidOutput) return;
    graphState.mermaidCode = mermaidCode;
    // Second consumer of the bundle: the transcript path loads it too, but the
    // graph panel can be the first thing a fresh page renders.
    try {
      await KV.load("mermaid");
    } catch {
      return;
    }
    try {
      const renderId = "mermaid-graph-" + Math.random().toString(36).slice(2);
      const { svg } = await mermaid.render(renderId, mermaidCode);
      // Sanitized sink (#468): diagram source is model/agent-produced.
      mermaidOutput.innerHTML = sanitizeDiagramSvg(svg);
      if (emptyState) emptyState.style.display = "none";

      const svgEl = mermaidOutput.querySelector("svg");
      if (svgEl) {
        svgEl.style.width = "100%";
        svgEl.style.height = "auto";
        const nodeEls = svgEl.querySelectorAll(".node");
        for (const el of nodeEls) {
          el.style.cursor = "pointer";
          el.addEventListener("click", (e) => {
            e.stopPropagation();
            const rawId = el.id || "";
            findAndInspectNode(rawId, el.textContent || "");
          });
        }
      }
    } catch (err) {
      console.error("Mermaid render error:", err);
      mermaidOutput.innerHTML =
        '<div class="panel-error">Render error: ' +
        esc(err.message || "") +
        "</div>";
    }
  }

  // ── Inspector Drawer ──
  function findAndInspectNode(rawNodeId, nodeText) {
    if (graphState.mode === "causal" && graphState.normalizedGraph) {
      for (const node of graphState.normalizedGraph.nodes) {
        if (
          rawNodeId.includes(escapeMermaidId(node.id)) ||
          nodeText.includes(node.label) ||
          nodeText.includes(node.id)
        ) {
          showInspectorForCausalNode(node);
          return;
        }
      }
    }
    if (graphState.mode === "team" && graphState.teamDef) {
      for (const agent of graphState.teamDef.agents || []) {
        if (
          rawNodeId.includes(escapeMermaidId(agent.id)) ||
          nodeText.includes(agent.name || agent.id)
        ) {
          showInspectorForAgentNode(agent);
          return;
        }
      }
    }
    showInspectorGeneric(rawNodeId, nodeText);
  }

  function showInspectorForCausalNode(node) {
    inspectorTitle.textContent = "Node: " + (node.label || node.id);
    const isStale = node.is_stale || node.is_root_cause;
    const badgeCls = isStale ? "stale" : "fresh";
    const badgeText = node.is_root_cause
      ? "Root Cause (Stale)"
      : isStale
        ? "Stale"
        : "Fresh";

    let html =
      '<div class="inspector-row"><div class="inspector-label">Type & Status</div><span class="inspector-badge ' +
      badgeCls +
      '">' +
      esc(badgeText) +
      '</span> · <span class="inspector-badge">' +
      esc(node.kind) +
      "</span></div>";

    html +=
      '<div class="inspector-row"><div class="inspector-label">Identifier</div><div class="inspector-val">' +
      esc(node.id) +
      "</div></div>";

    if (node.metadata) {
      if (node.metadata.seq !== undefined && node.metadata.seq !== null) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Sequence</div><div class="inspector-val">' +
          esc(String(node.metadata.seq)) +
          "</div></div>";
      }
      if (node.metadata.relation) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Relation</div><div class="inspector-val">' +
          esc(node.metadata.relation) +
          "</div></div>";
      }
      if (node.metadata.description) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Description</div><div class="inspector-val">' +
          esc(node.metadata.description) +
          "</div></div>";
      }
      if (node.metadata.causation_id) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Causation ID</div><div class="inspector-val">' +
          esc(node.metadata.causation_id) +
          "</div></div>";
      }
      if (
        Array.isArray(node.metadata.notes) &&
        node.metadata.notes.length > 0
      ) {
        html +=
          '<div class="inspector-row"><div class="inspector-label">Notes</div><div class="inspector-val">' +
          esc(node.metadata.notes.join("; ")) +
          "</div></div>";
      }
    }

    inspectorBody.innerHTML = html;
    inspectorDrawer.classList.remove("hidden");
  }

  function showInspectorForAgentNode(agent) {
    inspectorTitle.textContent = "Agent: " + (agent.name || agent.id);
    const status =
      graphState.activeTeamStatuses[agent.id] || agent.status || "pending";
    const badgeCls =
      status === "running"
        ? "running"
        : status === "completed"
          ? "completed"
          : status === "failed"
            ? "failed"
            : "";

    let html =
      '<div class="inspector-row"><div class="inspector-label">Status</div><span class="inspector-badge ' +
      badgeCls +
      '">' +
      esc(status) +
      "</span></div>";

    html +=
      '<div class="inspector-row"><div class="inspector-label">Agent ID</div><div class="inspector-val">' +
      esc(agent.id) +
      "</div></div>";

    if (agent.name) {
      html +=
        '<div class="inspector-row"><div class="inspector-label">Name</div><div class="inspector-val">' +
        esc(agent.name) +
        "</div></div>";
    }

    if (agent.prompt) {
      html +=
        '<div class="inspector-row"><div class="inspector-label">Task Prompt</div><div class="inspector-val">' +
        esc(agent.prompt) +
        "</div></div>";
    }

    if (agent.dependencies && agent.dependencies.length > 0) {
      html +=
        '<div class="inspector-row"><div class="inspector-label">Dependencies</div><div class="inspector-val">' +
        esc(agent.dependencies.join(", ")) +
        "</div></div>";
    }

    inspectorBody.innerHTML = html;
    inspectorDrawer.classList.remove("hidden");
  }

  function showInspectorGeneric(id, text) {
    inspectorTitle.textContent = "Node Details";
    inspectorBody.innerHTML =
      '<div class="inspector-row"><div class="inspector-label">Node Text</div><div class="inspector-val">' +
      esc(text) +
      '</div></div><div class="inspector-row"><div class="inspector-label">Element ID</div><div class="inspector-val">' +
      esc(id) +
      "</div></div>";
    inspectorDrawer.classList.remove("hidden");
  }

  // ── Scrubber Dispatch ──
  function dispatchScrubQuery(seq) {
    if (graphState.debounceTimer) clearTimeout(graphState.debounceTimer);
    graphState.currentSeq = seq;
    seqBadge.textContent = "Seq: " + seq + " / " + graphState.maxSeq;
    btnScrubLive.classList.remove("active");
    updateTimestampBadgeForSeq(seq);

    graphState.debounceTimer = setTimeout(() => {
      if (graphState.urn) {
        panelRpc("catalogWhy", {
          urn_or_path: graphState.urn,
          at: String(seq),
        });
      }
    }, 150);
  }

  function updateTimestampBadgeForSeq(seq) {
    if (!timestampBadge || !Array.isArray(graphState.historyEvents)) return;
    const ev = graphState.historyEvents.find((e) => e.seq === seq);
    if (ev?.recorded_at) {
      try {
        timestampBadge.textContent = new Date(
          ev.recorded_at,
        ).toLocaleTimeString();
      } catch {
        timestampBadge.textContent = ev.recorded_at;
      }
    } else {
      timestampBadge.textContent = "";
    }
  }

  // ── UI Listeners Wireup ──
  btnModeCausal.onclick = () => {
    graphState.mode = "causal";
    btnModeCausal.classList.add("active");
    btnModeTeam.classList.remove("active");
    causalControls.classList.remove("hidden");
    teamControls.classList.add("hidden");
    timeTravelBar.style.display = "flex";
    if (graphState.whyData) {
      const m = generateCausalMermaid(graphState.whyData);
      renderGraphMermaid(m);
    }
  };

  btnModeTeam.onclick = () => {
    graphState.mode = "team";
    btnModeTeam.classList.add("active");
    btnModeCausal.classList.remove("active");
    causalControls.classList.add("hidden");
    teamControls.classList.remove("hidden");
    timeTravelBar.style.display = "none";
    if (graphState.teamDef) {
      const m = generateTeamMermaid(
        graphState.teamDef,
        graphState.activeTeamStatuses,
      );
      renderGraphMermaid(m);
    } else {
      panelRpc("teamList");
    }
  };

  btnFetch.onclick = () => {
    const urn = urnInput.value.trim();
    if (!urn) return;
    graphState.urn = urn;
    graphState.currentSeq = null;
    btnScrubLive.classList.add("active");
    panelRpc("catalogWhy", { urn_or_path: urn });
    panelRpc("catalogHistory", { urn_or_path: urn, limit: 100 });
  };
  urnInput.onkeydown = (e) => {
    if (e.key === "Enter") btnFetch.click();
  };

  btnTeamFetch.onclick = () => {
    // The daemon exposes no per-id team fetch; teamList is the only source.
    panelRpc("teamList");
  };

  scrubSlider.oninput = () => {
    const seq = parseInt(scrubSlider.value, 10);
    dispatchScrubQuery(seq);
  };

  btnScrubPrev.onclick = () => {
    const cur =
      graphState.currentSeq !== null
        ? graphState.currentSeq
        : graphState.maxSeq;
    if (cur > graphState.minSeq) {
      const next = cur - 1;
      scrubSlider.value = String(next);
      dispatchScrubQuery(next);
    }
  };

  btnScrubNext.onclick = () => {
    const cur =
      graphState.currentSeq !== null
        ? graphState.currentSeq
        : graphState.maxSeq;
    if (cur < graphState.maxSeq) {
      const next = cur + 1;
      scrubSlider.value = String(next);
      dispatchScrubQuery(next);
    }
  };

  btnScrubLive.onclick = () => {
    graphState.currentSeq = null;
    btnScrubLive.classList.add("active");
    scrubSlider.value = String(graphState.maxSeq);
    seqBadge.textContent =
      "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
    updateTimestampBadgeForSeq(graphState.maxSeq);
    if (graphState.urn) {
      panelRpc("catalogWhy", { urn_or_path: graphState.urn });
    }
  };

  btnZoomIn.onclick = () => {
    graphState.transform.scale = Math.min(
      4.0,
      graphState.transform.scale * 1.2,
    );
    updateCanvasTransform();
  };

  btnZoomOut.onclick = () => {
    graphState.transform.scale = Math.max(
      0.2,
      graphState.transform.scale / 1.2,
    );
    updateCanvasTransform();
  };

  btnZoomReset.onclick = resetCanvasTransform;
  canvasViewport.ondblclick = resetCanvasTransform;

  canvasViewport.onwheel = (e) => {
    e.preventDefault();
    const factor = e.deltaY < 0 ? 1.15 : 0.85;
    graphState.transform.scale = Math.min(
      4.0,
      Math.max(0.2, graphState.transform.scale * factor),
    );
    updateCanvasTransform();
  };

  canvasViewport.onmousedown = (e) => {
    if (
      e.target.closest(".graph-zoom-controls") ||
      e.target.closest("#graph-inspector-drawer")
    )
      return;
    graphState.isDragging = true;
    graphState.dragStart = {
      x: e.clientX - graphState.transform.x,
      y: e.clientY - graphState.transform.y,
    };
    canvasViewport.classList.add("dragging");
  };

  window.addEventListener("mousemove", (e) => {
    if (graphState.isDragging) {
      graphState.transform.x = e.clientX - graphState.dragStart.x;
      graphState.transform.y = e.clientY - graphState.dragStart.y;
      updateCanvasTransform();
    }
  });

  window.addEventListener("mouseup", () => {
    if (graphState.isDragging) {
      graphState.isDragging = false;
      canvasViewport.classList.remove("dragging");
    }
  });

  btnCloseInspector.onclick = () => inspectorDrawer.classList.add("hidden");

  btnGraphSplit.onclick = () => {
    graphState.isFullWidth = !graphState.isFullWidth;
    graphPanel.classList.toggle("full-width", graphState.isFullWidth);
    const splitEl = $("content-split");
    if (splitEl)
      splitEl.classList.toggle("graph-full-width", graphState.isFullWidth);
    btnGraphSplit.textContent = graphState.isFullWidth ? "◧ Dock" : "◨ Split";
  };

  btnExportSvg.onclick = () => {
    const svgEl = mermaidOutput.querySelector("svg");
    if (!svgEl) return;
    const serializer = new XMLSerializer();
    const source = serializer.serializeToString(svgEl);
    const blob = new Blob([source], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    const baseName = graphState.urn
      ? graphState.urn.replace(/[^a-zA-Z0-9_-]/g, "_")
      : graphState.mode === "team"
        ? "team-task-dag"
        : "causal-graph";
    a.download = baseName + ".svg";
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  };

  btnCopyMermaid.onclick = () => {
    if (!graphState.mermaidCode) return;
    navigator.clipboard.writeText(graphState.mermaidCode).then(() => {
      const orig = btnCopyMermaid.textContent;
      btnCopyMermaid.textContent = "✓ Copied";
      setTimeout(() => {
        btnCopyMermaid.textContent = orig;
      }, 1500);
    });
  };

  btnGraph.onclick = () => {
    const isHidden = graphPanel.classList.toggle("hidden");
    const tabToggle = document.querySelector(".tab-graph-toggle");
    if (tabToggle) tabToggle.classList.toggle("active", !isHidden);
    // The node inspector is nested inside the panel (z-20 inside a z-10
    // surface): hiding the parent while the child is still open leaves an
    // invisible surface in `DISMISSABLE`, so Escape would spend itself on a
    // close control nobody can see.
    if (isHidden) inspectorDrawer.classList.add("hidden");
    if (!isHidden) {
      $("diff-panel")?.classList.add("hidden");
      if (!graphState.whyData && !graphState.teamDef) {
        if (urnInput.value.trim()) btnFetch.click();
      }
    }
  };

  btnCloseGraph.onclick = () => {
    graphPanel.classList.add("hidden");
    // Same reason as `btnGraph`: the nested inspector must not outlive its panel.
    inspectorDrawer.classList.add("hidden");
    const tabToggle = document.querySelector(".tab-graph-toggle");
    if (tabToggle) tabToggle.classList.remove("active");
    if (graphState.isFullWidth) {
      graphState.isFullWidth = false;
      graphPanel.classList.remove("full-width");
      const splitEl = $("content-split");
      if (splitEl) splitEl.classList.remove("graph-full-width");
      btnGraphSplit.textContent = "◨ Split";
    }
  };

  // Theme change listener for Mermaid diagram reactivity
  const themePicker = $("theme-picker");
  if (themePicker) {
    themePicker.addEventListener("change", () => {
      if (graphState.mermaidCode && !graphPanel.classList.contains("hidden")) {
        setTimeout(() => {
          renderGraphMermaid(graphState.mermaidCode);
        }, 50);
      }
    });
  }

  // Tab bar hook: a chip renderer, not a `renderTabBar` wrapper. The bar is
  // emptied before the extras run, so there is nothing to remove first — and a
  // re-init cannot stack a second wrapper (or a second chip).
  function renderGraphTabChip(bar) {
    if (!bar || !graphPanel) return;
    const graphTabBtn = document.createElement("div");
    graphTabBtn.className =
      "tab tab-graph-toggle" +
      (!graphPanel.classList.contains("hidden") ? " active" : "");
    graphTabBtn.innerHTML = "📊 Graph &amp; DAG";
    graphTabBtn.title = "Toggle Graph & DAG Visualizer";
    graphTabBtn.onclick = (e) => {
      e.stopPropagation();
      btnGraph?.click();
    };
    bar.appendChild(graphTabBtn);
  }
  // `initGraphVisualizer` is an IIFE, so this runs once; the guard is what keeps
  // a future second call from drawing the chip twice.
  if (!tabBarExtras.includes(renderGraphTabChip)) {
    tabBarExtras.push(renderGraphTabChip);
  }
  renderTabBar();

  // Hook into handleTabMessage for visualizer RPC results and streams
  const _h = handleTabMessage;
  handleTabMessage = function (tab, msg) {
    if (msg.type === "rpcResult") {
      if (msg.method === "catalogWhy") {
        const why = msg.data;
        if (why && !why.error) {
          graphState.whyData = why;
          graphState.normalizedGraph = normalizeWhyToGraph(why);
          const m = generateCausalMermaid(why);
          renderGraphMermaid(m);
          if (graphState.currentSeq !== null) {
            seqBadge.textContent =
              "Seq: " + graphState.currentSeq + " / " + graphState.maxSeq;
            btnScrubLive.classList.remove("active");
          } else {
            seqBadge.textContent =
              "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
            btnScrubLive.classList.add("active");
            if (scrubSlider) scrubSlider.value = String(graphState.maxSeq);
          }
        } else if (why?.error) {
          if (mermaidOutput) {
            mermaidOutput.innerHTML =
              '<div class="panel-error">❌ ' + esc(why.error) + "</div>";
          }
          if (emptyState) emptyState.style.display = "none";
        }
      } else if (msg.method === "catalogHistory") {
        const hist = msg.data;
        if (hist && Array.isArray(hist.events)) {
          graphState.historyEvents = hist.events;
          if (hist.events.length > 0) {
            const seqs = hist.events
              .map((e) => e.seq)
              .filter((s) => typeof s === "number");
            graphState.minSeq = seqs.length > 0 ? Math.min(...seqs) : 1;
            graphState.maxSeq = seqs.length > 0 ? Math.max(...seqs) : 1;
            if (scrubSlider) {
              scrubSlider.min = String(graphState.minSeq);
              scrubSlider.max = String(graphState.maxSeq);
              scrubSlider.value = String(
                graphState.currentSeq !== null
                  ? graphState.currentSeq
                  : graphState.maxSeq,
              );
              scrubSlider.disabled = false;
            }
            if (graphState.currentSeq === null) {
              seqBadge.textContent =
                "Seq: " + graphState.maxSeq + " / " + graphState.maxSeq;
              updateTimestampBadgeForSeq(graphState.maxSeq);
            }
          }
        }
      } else if (msg.method === "teamList") {
        const team =
          msg.data?.team ||
          (Array.isArray(msg.data?.teams) ? msg.data.teams[0] : msg.data);
        if (team && Array.isArray(team.agents) && team.agents.length > 0) {
          graphState.teamDef = team;
          teamStatusBadge.textContent = team.status || "Active";
          teamStatusBadge.className =
            "graph-badge" + (team.status === "running" ? " active" : "");
          const m = generateTeamMermaid(team, graphState.activeTeamStatuses);
          renderGraphMermaid(m);
        } else {
          teamStatusBadge.textContent = "No teams";
          teamStatusBadge.className = "graph-badge";
          if (mermaidOutput) mermaidOutput.innerHTML = "";
          if (emptyState) {
            emptyState.style.display = "block";
            emptyState.textContent = "No active multi-agent teams found.";
          }
        }
      }
    } else if (msg.type === "teamEvent") {
      const data = msg.data || {};
      const method = msg.method || "";
      if (method === "team/started") {
        graphState.activeTeamStatuses = {};
        teamStatusBadge.textContent = "Running";
        teamStatusBadge.className = "graph-badge active";
      } else if (method === "team/wave_started") {
        for (const id of data.agent_ids || []) {
          graphState.activeTeamStatuses[id] = "running";
        }
      } else if (method === "team/agent_progress") {
        if (data.agent_id) {
          graphState.activeTeamStatuses[data.agent_id] = "running";
        }
      } else if (method === "team/agent_completed") {
        if (data.agent_id) {
          graphState.activeTeamStatuses[data.agent_id] = data.success
            ? "completed"
            : "failed";
        }
      } else if (method === "team/completed") {
        teamStatusBadge.textContent = data.success ? "Completed" : "Failed";
        teamStatusBadge.className = "graph-badge";
      }
      if (graphState.mode === "team" && graphState.teamDef) {
        const m = generateTeamMermaid(
          graphState.teamDef,
          graphState.activeTeamStatuses,
        );
        renderGraphMermaid(m);
      }
    } else if (msg.type === "catalogEvent") {
      if (
        graphState.mode === "causal" &&
        graphState.urn &&
        graphState.currentSeq === null
      ) {
        panelRpc("catalogWhy", { urn_or_path: graphState.urn });
        panelRpc("catalogHistory", { urn_or_path: graphState.urn, limit: 100 });
      }
    }

    _h(tab, msg);
  };
})();

inputEl.focus();

// ═══════════════════════════════════════════════════════════════
// 9. Mailbox Email-Client Panel (read-only oversight, issue #136)
// ══════════════════════════════════════════════���════════════════
(function initMailboxPanel() {
  const panel = $("mailbox-panel");
  if (!panel) return;
  const listEl = $("mailbox-list"),
    readingEl = $("mailbox-reading"),
    healthEl = $("mailbox-health"),
    panesEl = $("mailbox-panes"),
    badge = $("mailbox-status-badge");
  let activeFolder = "inbox";
  let foldersData = null;
  let selectedId = null;
  let refreshTimer = null;

  function wsOpen() {
    const ws = getActiveWs();
    return !!ws && ws.readyState === 1;
  }
  function setBadge(kind, text) {
    badge.className = "mailbox-badge" + (kind ? " " + kind : "");
    badge.textContent = text;
  }
  function escAttr(v) {
    return esc(String(v === undefined || v === null ? "" : v)).replace(
      /"/g,
      "&quot;",
    );
  }
  function str(v, dflt) {
    return typeof v === "string" && v ? v : dflt || "—";
  }
  function fmtSecs(v) {
    const n = Number(v);
    if (!isFinite(n) || n <= 0) return "—";
    try {
      return new Date(n * 1000).toLocaleString();
    } catch (e) {
      return "—";
    }
  }
  function attClass(att) {
    if (att === "verified" || att === "self") return "verified";
    if (att === "invalid" || att === "unknown_peer") return att;
    return "missing";
  }
  function attBadge(m) {
    const p =
      m && typeof m.provenance === "object" && m.provenance ? m.provenance : {};
    return (
      '<span class="mailbox-att ' +
      attClass(p.attestation) +
      '">' +
      esc(str(p.attestation, "missing")) +
      "</span>"
    );
  }
  function provStrip(m) {
    const p =
      m && typeof m.provenance === "object" && m.provenance ? m.provenance : {};
    return (
      '<div class="mailbox-provenance">' +
      "<span>peer: <b>" +
      esc(str(p.peer, "unknown_peer")) +
      "</b></span>" +
      "<span>alias: <b>" +
      esc(str(p.alias, "—")) +
      "</b></span>" +
      "<span>tier: <b>" +
      esc(str(p.tier, "—")) +
      "</b></span>" +
      '<span>attestation: <b class="mailbox-att ' +
      attClass(p.attestation) +
      '">' +
      esc(str(p.attestation, "missing")) +
      "</b></span>" +
      "</div>"
    );
  }
  function payloadText(m) {
    const p = m ? m.payload : undefined;
    if (p === undefined || p === null) return "(empty payload)";
    // build_envelope wraps payload as a REAL JSON OBJECT {"text": payload};
    // unwrap the same canonical single-key shape here as the string branch
    // below, so object-form payloads render as text instead of raw JSON.
    // Multi-key objects and non-string text keep the raw render (cb57844).
    if (
      p &&
      typeof p === "object" &&
      !Array.isArray(p) &&
      Object.keys(p).length === 1 &&
      typeof p.text === "string"
    )
      return p.text;
    if (typeof p === "string") {
      try {
        const o = JSON.parse(p);
        // Unwrap ONLY the canonical single-key `{"text": ...}` fixture
        // payload; multi-key objects keep the raw JSON render so sibling
        // fields stay visible in the oversight pane.
        if (
          o &&
          typeof o === "object" &&
          !Array.isArray(o) &&
          typeof o.text === "string" &&
          Object.keys(o).length === 1
        )
          return o.text;
      } catch (e) {
        /* plain text payload */
      }
      return p;
    }
    try {
      return JSON.stringify(p, null, 2);
    } catch (e) {
      return String(p);
    }
  }
  function mbSend(method, params) {
    if (!wsOpen()) {
      setBadge("err", "Offline");
      renderMailboxError("Offline — daemon not connected.");
      return;
    }
    const msg = { action: "mailbox", method: method };
    if (params) msg.params = params;
    getActiveWs().send(JSON.stringify(msg));
    setBadge("", "Loading…");
  }
  function refresh() {
    if (activeFolder === "health") mbSend("mailbox.health");
    else mbSend("mailbox.list");
  }
  function startTimer() {
    if (refreshTimer) return;
    refreshTimer = setInterval(function () {
      if (!panel.classList.contains("hidden") && wsOpen()) refresh();
    }, 10000);
  }
  function stopTimer() {
    if (refreshTimer) {
      clearInterval(refreshTimer);
      refreshTimer = null;
    }
  }
  function showPanes() {
    healthEl.classList.add("hidden");
    panesEl.classList.remove("hidden");
  }
  function showHealth() {
    panesEl.classList.add("hidden");
    healthEl.classList.remove("hidden");
  }
  function renderList() {
    showPanes();
    const arr = foldersData ? foldersData[activeFolder] : null;
    if (!Array.isArray(arr)) {
      listEl.innerHTML =
        '<div class="mailbox-empty">No data for this folder yet.</div>';
      return;
    }
    if (arr.length === 0) {
      listEl.innerHTML =
        '<div class="mailbox-empty">No messages in this folder.</div>';
      return;
    }
    listEl.innerHTML = arr
      .map(function (m) {
        if (!m || typeof m !== "object") return "";
        const id = typeof m.messageId === "string" ? m.messageId : "";
        const sel = id && id === selectedId ? " selected" : "";
        const via =
          activeFolder === "queued" && m.queuedPeer
            ? '<span class="mailbox-row-type">via ' +
              esc(String(m.queuedPeer)) +
              "</span>"
            : "";
        return (
          '<div class="mailbox-row' +
          sel +
          '" data-mid="' +
          escAttr(id) +
          '">' +
          '<div class="mailbox-row-top"><span class="mailbox-row-from">' +
          esc(str(m.from, "?")) +
          " → " +
          esc(str(m.to, "?")) +
          "</span>" +
          attBadge(m) +
          "</div>" +
          '<div class="mailbox-row-sub"><span class="mailbox-row-time">' +
          esc(fmtSecs(m.createdAt)) +
          "</span>" +
          '<span class="mailbox-row-type">' +
          esc(str(m.type, "—")) +
          "</span>" +
          via +
          "</div></div>"
        );
      })
      .join("");
  }
  function renderReading(m) {
    if (!m || typeof m !== "object") {
      readingEl.innerHTML =
        '<div class="mailbox-empty">Message not found (missing or malformed detail).</div>';
      return;
    }
    readingEl.innerHTML =
      provStrip(m) +
      '<div class="mailbox-msg-meta">from: <b>' +
      esc(str(m.from)) +
      "</b><br>to: <b>" +
      esc(str(m.to)) +
      "</b><br>type: " +
      esc(str(m.type)) +
      " · created: " +
      esc(fmtSecs(m.createdAt)) +
      " · expires: " +
      esc(fmtSecs(m.expiresAt)) +
      (m.queuedPeer ? " · queued via " + esc(String(m.queuedPeer)) : "") +
      (m.refArtifactUrn
        ? "<br>artifact: " + esc(String(m.refArtifactUrn))
        : "") +
      (m.refArtifactHash ? " · hash: " + esc(String(m.refArtifactHash)) : "") +
      "</div>" +
      (m.correlationId
        ? '<button id="btn-mailbox-thread" class="mailbox-btn">🧵 View thread</button>'
        : "") +
      '<div id="mailbox-thread-box"></div>' +
      '<div class="mailbox-msg-payload">' +
      esc(payloadText(m)) +
      "</div>";
    const tb = $("btn-mailbox-thread");
    if (tb)
      tb.addEventListener("click", function () {
        mbSend("mailbox.thread", { correlation_id: m.correlationId });
      });
  }
  function renderThread(d) {
    const box = $("mailbox-thread-box");
    if (!box) return;
    const msgs = d && Array.isArray(d.messages) ? d.messages : null;
    if (!msgs) {
      box.innerHTML =
        '<div class="mailbox-thread-head">Thread unavailable (malformed response).</div>';
      return;
    }
    if (msgs.length === 0) {
      box.innerHTML =
        '<div class="mailbox-thread-head">Thread: no messages.</div>';
      return;
    }
    box.innerHTML =
      '<div class="mailbox-thread-head">🧵 Thread (' +
      msgs.length +
      " message" +
      (msgs.length === 1 ? "" : "s") +
      ", grouped by correlation_id)</div>" +
      msgs
        .map(function (tm) {
          if (!tm || typeof tm !== "object") return "";
          // The selected message is already rendered in full by the reading
          // pane directly below this thread box (payload card included), so
          // rendering its payload here too duplicated it back-to-back —
          // most visibly for 1-message threads ("🧵 Thread (1 message…)").
          // Thread rows show summary only for the message open in the
          // detail pane; every other thread row keeps its full payload.
          const isOpenInDetail =
            typeof tm.messageId === "string" &&
            tm.messageId !== "" &&
            tm.messageId === selectedId;
          return (
            '<div class="mailbox-thread-item">' +
            provStrip(tm) +
            '<div class="mailbox-msg-meta">' +
            esc(str(tm.from)) +
            " → " +
            esc(str(tm.to)) +
            " · " +
            esc(fmtSecs(tm.createdAt)) +
            " · " +
            esc(str(tm.type)) +
            "</div>" +
            (isOpenInDetail
              ? ""
              : '<div class="mailbox-msg-payload">' +
                esc(payloadText(tm)) +
                "</div>") +
            "</div>"
          );
        })
        .join("");
  }
  function renderHealth(d) {
    showHealth();
    if (!d || typeof d !== "object") {
      healthEl.innerHTML =
        '<div class="mailbox-empty">Health unavailable (malformed response).</div>';
      return;
    }
    const peers = Array.isArray(d.peers) ? d.peers : [];
    const js =
      d.journalStats && typeof d.journalStats === "object"
        ? d.journalStats
        : null;
    let html = "<h4>Peer depth &amp; capacity</h4>";
    if (peers.length === 0)
      html +=
        '<div class="mailbox-empty">No mesh peers with mailbox state.</div>';
    html += peers
      .map(function (p) {
        if (!p || typeof p !== "object") return "";
        const cap = Number(p.inboxCapacity) || 0;
        const depth = Number(p.inboxDepth) || 0;
        const out = Number(p.outboundDepth) || 0;
        const drops = Number(p.drops) || 0;
        const pct =
          cap > 0 ? Math.min(100, Math.round((depth / cap) * 100)) : 0;
        return (
          '<div class="mailbox-peer"><div class="mailbox-peer-name">' +
          esc(str(p.alias, str(p.peer, "unknown_peer"))) +
          (p.tier
            ? ' <span class="mailbox-row-type">(' +
              esc(String(p.tier)) +
              ")</span>"
            : "") +
          "</div>" +
          '<div class="mailbox-bar"><div style="width:' +
          pct +
          '%"></div></div>' +
          '<div class="mailbox-bar-label">inbox ' +
          depth +
          "/" +
          cap +
          " · outbound " +
          out +
          " pending · drops: " +
          drops +
          "</div></div>"
        );
      })
      .join("");
    html += "<h4>Journal counters</h4>";
    if (!js) {
      html +=
        '<div class="mailbox-empty">journal_stats missing from response.</div>';
    } else {
      const keys = [
        "outboundDropped",
        "inboxDropped",
        "deliveredTotal",
        "duplicatesSuppressed",
        "expiredDropped",
        "staleDropped",
        "rejectedTotal",
        "ackedTotal",
        "wakesFired",
        "outboundPending",
        "peersWithPending",
        "inboxDepth",
      ];
      html +=
        '<div class="mailbox-stats-grid">' +
        keys
          .map(function (k) {
            const v = Number(js[k]);
            const val = isFinite(v) ? v : 0;
            const label = k.replace(/([A-Z])/g, " $1").toLowerCase();
            const cls =
              /dropped|expired|stale|rejected/.test(label) && val > 0
                ? " bad"
                : /delivered|acked/.test(label) && val > 0
                  ? " good"
                  : "";
            return (
              '<div class="mailbox-stat">' +
              esc(label) +
              '<b class="' +
              cls.trim() +
              '">' +
              val +
              "</b></div>"
            );
          })
          .join("") +
        "</div>";
    }
    healthEl.innerHTML = html;
  }
  function renderMailboxError(err) {
    if (activeFolder === "health") {
      showHealth();
      healthEl.innerHTML =
        '<div class="mailbox-empty">⚠ ' + esc(err) + "</div>";
    } else {
      showPanes();
      listEl.innerHTML = '<div class="mailbox-empty">⚠ ' + esc(err) + "</div>";
    }
  }
  function onMailboxResult(msg) {
    if (panel.classList.contains("hidden")) return;
    if (msg.error) {
      setBadge("err", "Error");
      renderMailboxError(String(msg.error));
      return;
    }
    setBadge("ok", "Live");
    const data = msg.data;
    if (msg.method === "mailbox.list") {
      foldersData =
        data &&
        typeof data === "object" &&
        data.folders &&
        typeof data.folders === "object"
          ? data.folders
          : null;
      // Issue #186: if the selected message vanished from every folder
      // (in-memory journal cleared on daemon restart), retire the selection
      // instead of leaving a dead payload/thread pane behind. Only retire on
      // positive evidence — a malformed response (foldersData null) keeps
      // the current selection.
      if (selectedId && foldersData) {
        const stillThere = Object.keys(foldersData).some(function (k) {
          return (
            Array.isArray(foldersData[k]) &&
            foldersData[k].some(function (x) {
              return x && x.messageId === selectedId;
            })
          );
        });
        if (!stillThere) {
          selectedId = null;
          const threadBox = $("mailbox-thread-box");
          if (threadBox) threadBox.innerHTML = "";
          readingEl.innerHTML =
            '<div class="mailbox-empty">Selection retired — the mailbox journal is in-memory and clears on daemon restart.</div>';
        }
      }
      // A stale list response must not flip the Health tab back to the panes.
      if (activeFolder !== "health") renderList();
    } else if (msg.method === "mailbox.detail") {
      renderReading(data && typeof data === "object" ? data.message : null);
    } else if (msg.method === "mailbox.thread") {
      renderThread(data);
    } else if (msg.method === "mailbox.health") {
      renderHealth(data);
    }
  }
  // Intercept mailboxResult before the generic handler (pattern: L2583/L3566).
  const _h = handleTabMessage;
  handleTabMessage = function (tab, msg) {
    if (msg && msg.type === "mailboxResult") onMailboxResult(msg);
    return _h(tab, msg);
  };
  listEl.addEventListener("click", function (ev) {
    const row = ev.target.closest(".mailbox-row");
    if (!row) return;
    selectedId = row.getAttribute("data-mid");
    const arr = foldersData ? foldersData[activeFolder] : null;
    const m = Array.isArray(arr)
      ? arr.find(function (x) {
          return x && x.messageId === selectedId;
        })
      : null;
    renderList();
    renderReading(m);
    if (m && m.correlationId)
      mbSend("mailbox.thread", { correlation_id: m.correlationId });
  });
  panel.querySelectorAll(".mailbox-tab").forEach(function (btn) {
    btn.addEventListener("click", function () {
      panel.querySelectorAll(".mailbox-tab").forEach(function (b) {
        b.classList.remove("active");
      });
      btn.classList.add("active");
      activeFolder = btn.getAttribute("data-folder") || "inbox";
      if (activeFolder === "health") showHealth();
      else showPanes();
      refresh();
    });
  });
  $("btn-mailbox").addEventListener("click", function () {
    panel.classList.remove("hidden");
    refresh();
    startTimer();
  });
  $("btn-mailbox-close").addEventListener("click", function () {
    panel.classList.add("hidden");
    stopTimer();
  });
  $("btn-mailbox-refresh").addEventListener("click", function () {
    refresh();
  });
  // 24A layer 4: the SmartUI activity-feed component dispatches this when
  // new mailbox.delivered correlation ids appear in the fleet event feed —
  // drive the panel's existing refresh path. The panel's own poll timer
  // fallback above is untouched (event fires only while panel is open).
  document.addEventListener("kervan:mailbox-delivered", function (ev) {
    if (
      !panel.classList.contains("hidden") &&
      ev &&
      ev.detail &&
      ev.detail.ids &&
      ev.detail.ids.length
    ) {
      refresh();
    }
  });
})();
